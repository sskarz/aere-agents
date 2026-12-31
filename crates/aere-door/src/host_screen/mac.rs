//! Native macOS screen capture, VideoToolbox H.264 encoding, live permission
//! and session-lock checks, `CGEvent` input injection, passive local-input
//! yielding (pointer + keyboard + modifiers), clipboard Copy with concealed /
//! transient filtering and generation checks, keyboard layout lookup, and
//! held-state recovery.
//!
//! Uses only documented public Apple frameworks (zero private APIs, zero
//! network, zero OS prompts during unit tests).

#![deny(clippy::undocumented_unsafe_blocks)]
#![expect(
    unsafe_code,
    reason = "Apple ScreenCaptureKit, VideoToolbox, CoreGraphics, CoreMedia, CoreVideo, ApplicationServices, AppKit, and Carbon frameworks have no safe wrappers among aere-door's dependencies"
)]

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use aere_wire::{
    DisplayInfo, HandAct, HandsHeld, Picture, ScreenButton, ScreenModifiers, ScreenPace, ScreenSize,
};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use tokio::sync::{oneshot, watch};

use super::{
    DisplayRect, PERSON_PRIORITY, VK_ANSI_C, VK_ANSI_V, VK_COMMAND, VK_CONTROL, VK_FUNCTION,
    VK_OPTION, VK_RETURN, VK_SHIFT, VK_TAB,
};
use crate::engine::{CopyGate, PreparedAct, ScreenCapture};

/// `"AereHand"` marker stored in `kCGEventSourceUserData` so local checks ignore synthetic events.
const MARK: i64 = 0x4165_7265_4861_6E64;

// CoreGraphics event constants (verified against CGEventTypes.h / IOLLEvent.h).
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_SCROLL_WHEEL: u32 = 22;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_MOUSE_EVENT_DELTA_X: u32 = 4;
const K_CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

const K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
const K_CG_EVENT_FLAG_MASK_NUMERIC_PAD: u64 = 0x0020_0000;
const K_CG_EVENT_FLAG_MASK_SECONDARY_FN: u64 = 0x0080_0000;

// HIToolbox arrow keys and Unicode translation constants.
const VK_LEFT_ARROW: u16 = 0x7B;
const VK_RIGHT_ARROW: u16 = 0x7C;
const VK_DOWN_ARROW: u16 = 0x7D;
const VK_UP_ARROW: u16 = 0x7E;
const K_UC_KEY_ACTION_DOWN: u16 = 0;
const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;
const SHIFT_KEY_MODIFIER_STATE: u32 = 2;

// CoreFoundation / CoreMedia / CoreVideo / ScreenCaptureKit constants.
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CF_RUN_LOOP_ENTRY: usize = 1;
const K_CM_VIDEO_CODEC_TYPE_H264: u32 = u32::from_be_bytes(*b"avc1");
const K_CV_PIXEL_FORMAT_420_BIPLANAR_VIDEO: u32 = u32::from_be_bytes(*b"420v");
const K_CM_TIME_FLAGS_VALID: u32 = 1;
const K_SC_STREAM_OUTPUT_TYPE_SCREEN: isize = 0;
const K_SC_FRAME_STATUS_COMPLETE: i64 = 0;
const K_SC_STREAM_ERROR_USER_STOPPED: isize = -3817;
const MAX_DISPLAYS_QUERY: u32 = 16;
const MAX_UNICODE_EVENT_UNITS: usize = 20;
const COPY_POLL_ATTEMPTS: usize = 20;
const COPY_POLL_INTERVAL: Duration = Duration::from_millis(50);

// Clang Blocks runtime flag indicating copy/dispose helpers are present.
const BLOCK_HAS_COPY_DISPOSE: i32 = 1 << 25;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
struct ObjcSuper {
    receiver: *mut c_void,
    super_class: *const c_void,
}

#[repr(C)]
struct CFRunLoopObserverContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
}

type CGEventTapCallback = extern "C" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void;

type CFRunLoopObserverCallback =
    extern "C" fn(observer: *mut c_void, activity: usize, info: *mut c_void);

type VTCompressionOutputCallback = extern "C" fn(
    output_callback_ref_con: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: i32,
    info_flags: u32,
    sample_buffer: *mut c_void,
);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    #[cfg(not(test))]
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    #[cfg(not(test))]
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFNumberCreate(
        allocator: *const c_void,
        the_type: isize,
        value: *const c_void,
    ) -> *mut c_void;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value: *mut c_void) -> u8;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> u8;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFMachPortInvalidate(port: *mut c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopObserverCreate(
        allocator: *const c_void,
        activities: usize,
        repeats: u8,
        order: isize,
        callout: CFRunLoopObserverCallback,
        context: *mut CFRunLoopObserverContext,
    ) -> *mut c_void;
    fn CFRunLoopAddObserver(rl: *mut c_void, observer: *mut c_void, mode: *const c_void);
    fn CFRunLoopObserverInvalidate(observer: *mut c_void);
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: *mut c_void);
    fn CFRunLoopWakeUp(rl: *mut c_void);
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    static kCFBooleanTrue: *const c_void;
    static kCFBooleanFalse: *const c_void;
    static kCFRunLoopCommonModes: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> u8;
    #[cfg(not(test))]
    fn CGRequestScreenCaptureAccess() -> u8;
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *mut c_void);
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventSourceSetUserData(source: *mut c_void, user_data: i64);
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: u8,
    ) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(
        event: *mut c_void,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallback,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: u8);
    static kCGColorSpaceSRGB: *const c_void;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMClockGetHostTimeClock() -> *const c_void;
    fn CMClockGetTime(clock: *const c_void) -> CMTime;
    fn CMTimeAdd(lhs: CMTime, rhs: CMTime) -> CMTime;
    fn CMTimeCompare(lhs: CMTime, rhs: CMTime) -> i32;
    fn CMSampleBufferIsValid(sbuf: *const c_void) -> u8;
    fn CMSampleBufferGetImageBuffer(sbuf: *const c_void) -> *mut c_void;
    fn CMSampleBufferGetDataBuffer(sbuf: *const c_void) -> *mut c_void;
    fn CMSampleBufferGetFormatDescription(sbuf: *const c_void) -> *const c_void;
    fn CMSampleBufferGetSampleAttachmentsArray(
        sbuf: *const c_void,
        create_if_necessary: u8,
    ) -> *const c_void;
    fn CMBlockBufferGetDataLength(buffer: *const c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(
        source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        destination: *mut c_void,
    ) -> i32;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        video_desc: *const c_void,
        parameter_set_index: usize,
        parameter_set_pointer_out: *mut *const u8,
        parameter_set_size_out: *mut usize,
        parameter_set_count_out: *mut usize,
        nal_unit_header_length_out: *mut i32,
    ) -> i32;
    static kCMSampleAttachmentKey_NotSync: *const c_void;
    static kCMTimeInvalid: CMTime;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferGetWidth(pixel_buffer: *const c_void) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: *const c_void) -> usize;
    static kCVImageBufferColorPrimaries_ITU_R_709_2: *const c_void;
    static kCVImageBufferTransferFunction_ITU_R_709_2: *const c_void;
    static kCVImageBufferYCbCrMatrix_ITU_R_709_2: *const c_void;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTCompressionSessionCreate(
        allocator: *const c_void,
        width: i32,
        height: i32,
        codec_type: u32,
        encoder_specification: *const c_void,
        source_image_buffer_attributes: *const c_void,
        compressed_data_allocator: *const c_void,
        output_callback: VTCompressionOutputCallback,
        output_callback_ref_con: *mut c_void,
        compression_session_out: *mut *mut c_void,
    ) -> i32;
    fn VTCompressionSessionEncodeFrame(
        session: *mut c_void,
        image_buffer: *mut c_void,
        presentation_time_stamp: CMTime,
        duration: CMTime,
        frame_properties: *const c_void,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> i32;
    fn VTCompressionSessionCompleteFrames(
        session: *mut c_void,
        complete_until_presentation_time_stamp: CMTime,
    ) -> i32;
    fn VTCompressionSessionPrepareToEncodeFrames(session: *mut c_void) -> i32;
    fn VTCompressionSessionInvalidate(session: *mut c_void);
    fn VTSessionSetProperty(
        session: *mut c_void,
        property_key: *const c_void,
        property_value: *const c_void,
    ) -> i32;
    static kVTVideoEncoderSpecification_EnableLowLatencyRateControl: *const c_void;
    static kVTCompressionPropertyKey_RealTime: *const c_void;
    static kVTCompressionPropertyKey_ProfileLevel: *const c_void;
    static kVTProfileLevel_H264_High_AutoLevel: *const c_void;
    static kVTCompressionPropertyKey_AllowFrameReordering: *const c_void;
    static kVTCompressionPropertyKey_ExpectedFrameRate: *const c_void;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: *const c_void;
    static kVTCompressionPropertyKey_AverageBitRate: *const c_void;
    static kVTCompressionPropertyKey_ColorPrimaries: *const c_void;
    static kVTCompressionPropertyKey_TransferFunction: *const c_void;
    static kVTCompressionPropertyKey_YCbCrMatrix: *const c_void;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: *const c_void;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(
        input_source: *const c_void,
        property_key: *const c_void,
    ) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        key_layout_ptr: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    static kTISPropertyInputSourceID: *const c_void;
}

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {
    static SCStreamFrameInfoStatus: *const c_void;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn objc_getProtocol(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_msgSendSuper();
    fn objc_allocateClassPair(
        superclass: *const c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    fn objc_registerClassPair(cls: *mut c_void);
    fn class_addProtocol(cls: *mut c_void, protocol: *const c_void) -> u8;
    fn class_addMethod(
        cls: *mut c_void,
        name: *const c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> u8;
    fn class_addIvar(
        cls: *mut c_void,
        name: *const c_char,
        size: usize,
        alignment: u8,
        types: *const c_char,
    ) -> u8;
    fn class_getInstanceVariable(cls: *const c_void, name: *const c_char) -> *const c_void;
    fn ivar_getOffset(ivar: *const c_void) -> isize;
    fn objc_retain(obj: *mut c_void) -> *mut c_void;
    fn objc_release(obj: *mut c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
    static _NSConcreteStackBlock: c_void;
}

/// RAII wrapper for an owned CoreFoundation object.
struct CfOwned(*const c_void);

// SAFETY: CoreFoundation pixel buffers and dictionaries held briefly here are thread-safe to transfer.
unsafe impl Send for CfOwned {}

impl CfOwned {
    fn new(ptr: *const c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn retain(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is a non-null CoreFoundation reference.
        unsafe { CFRetain(ptr) };
        Some(Self(ptr))
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: `CfOwned` only wraps non-null owned CoreFoundation references.
        unsafe { CFRelease(self.0) };
    }
}

/// RAII wrapper for an owned Objective-C object.
struct ObjOwned(*mut c_void);

// SAFETY: Objective-C objects held here are thread-safe framework handles synchronized by callers.
unsafe impl Send for ObjOwned {}
// SAFETY: Objective-C objects held here are synchronized by callers' mutexes.
unsafe impl Sync for ObjOwned {}

impl ObjOwned {
    fn from_owned(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn retain(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is a non-null Objective-C object reference.
        unsafe { objc_retain(ptr) };
        Some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for ObjOwned {
    fn drop(&mut self) {
        // SAFETY: `ObjOwned` owns one retain count for `self.0`.
        unsafe { objc_release(self.0) };
    }
}

/// RAII wrapper for an owned `dispatch_queue_t`.
struct DispatchQueue(*mut c_void);

// SAFETY: Serial GCD dispatch queues are safe to send and share across threads.
unsafe impl Send for DispatchQueue {}
// SAFETY: GCD dispatch queues are thread-safe.
unsafe impl Sync for DispatchQueue {}

impl DispatchQueue {
    fn serial(label: &CStr) -> Option<Self> {
        // SAFETY: `label` is a valid NUL-terminated C string; null attr creates a serial queue.
        let ptr = unsafe { dispatch_queue_create(label.as_ptr(), null()) };
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for DispatchQueue {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned non-null dispatch queue created by `dispatch_queue_create`.
        unsafe { dispatch_release(self.0) };
    }
}

fn cf_string(text: &str) -> Option<CfOwned> {
    let c = CString::new(text).ok()?;
    // SAFETY: `c` is a valid NUL-terminated UTF-8 string.
    let raw = unsafe { CFStringCreateWithCString(null(), c.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    CfOwned::new(raw)
}

fn cf_string_to_rust(cf: *const c_void) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    // SAFETY: `cf` is non-null; query UTF-8 length bound and copy into a properly sized buffer.
    unsafe {
        let len = CFStringGetLength(cf);
        let cap =
            CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8).checked_add(1)?;
        if cap <= 0 || cap > 4 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0_u8; cap as usize];
        if CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast::<c_char>(),
            cap,
            K_CF_STRING_ENCODING_UTF8,
        ) == 0
        {
            return None;
        }
        CStr::from_ptr(buf.as_ptr().cast::<c_char>())
            .to_str()
            .ok()
            .map(str::to_owned)
    }
}

fn cf_number_i32(value: i32) -> Option<CfOwned> {
    // SAFETY: `value` lives on the stack for the duration of `CFNumberCreate`, which copies it.
    let raw = unsafe {
        CFNumberCreate(
            null(),
            K_CF_NUMBER_SINT32_TYPE,
            (&raw const value).cast::<c_void>(),
        )
    };
    CfOwned::new(raw)
}

fn cf_single_dict(key: *const c_void, value: *const c_void) -> Option<CfOwned> {
    let keys = [key];
    let values = [value];
    // SAFETY: `keys` and `values` are valid single-element arrays; callbacks are immortal CoreFoundation globals.
    let raw = unsafe {
        CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
        )
    };
    CfOwned::new(raw)
}

fn cf_bool_is_true(value: *const c_void) -> bool {
    if value.is_null() {
        return false;
    }
    // SAFETY: Check CFTypeID before interpreting `value` as a `CFBooleanRef`.
    unsafe { CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value) != 0 }
}

fn cf_number_i64(value: *const c_void) -> Option<i64> {
    if value.is_null() {
        return None;
    }
    // SAFETY: Check CFTypeID before reading `CFNumberRef` as `i64`.
    unsafe {
        if CFGetTypeID(value) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        (CFNumberGetValue(
            value,
            K_CF_NUMBER_SINT64_TYPE,
            (&raw mut out).cast::<c_void>(),
        ) != 0)
            .then_some(out)
    }
}

/// Live Screen Recording check (never prompts).
pub(super) fn is_screen_capture_allowed() -> bool {
    // SAFETY: `CGPreflightScreenCaptureAccess` takes no arguments and returns a C bool.
    unsafe { CGPreflightScreenCaptureAccess() != 0 }
}

/// Ask macOS once for Screen Recording permission (disabled in unit tests).
#[cfg(not(test))]
pub(super) fn prompt_screen_capture_once() {
    // SAFETY: `CGRequestScreenCaptureAccess` takes no arguments and returns a C bool.
    unsafe {
        let _ = CGRequestScreenCaptureAccess();
    }
}

/// Live Accessibility check (never caches start-time authorization state).
pub(super) fn is_process_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` takes no arguments and returns a C Boolean.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Ask macOS once for Accessibility permission (disabled in unit tests).
#[cfg(not(test))]
pub(super) fn prompt_accessibility_once() {
    // SAFETY: `kAXTrustedCheckOptionPrompt` and `kCFBooleanTrue` are immortal framework globals.
    unsafe {
        if let Some(dict) = cf_single_dict(kAXTrustedCheckOptionPrompt, kCFBooleanTrue) {
            let _ = AXIsProcessTrustedWithOptions(dict.as_ptr());
        }
    }
}

/// Fail-closed check for login window / locked screen / non-console session.
pub(super) fn is_session_locked() -> bool {
    // SAFETY: `CGSessionCopyCurrentDictionary` returns either null or an owned CFDictionary.
    let Some(dict) = CfOwned::new(unsafe { CGSessionCopyCurrentDictionary() }) else {
        return true;
    };
    let Some(locked_key) = cf_string("CGSSessionScreenIsLocked") else {
        return true;
    };
    let Some(console_key) = cf_string("kCGSSessionOnConsoleKey") else {
        return true;
    };
    // SAFETY: Keys and dictionary are valid non-null CoreFoundation references.
    let locked_val = unsafe { CFDictionaryGetValue(dict.as_ptr(), locked_key.as_ptr()) };
    if cf_bool_is_true(locked_val) {
        return true;
    }
    // SAFETY: Keys and dictionary are valid non-null CoreFoundation references.
    let console_val = unsafe { CFDictionaryGetValue(dict.as_ptr(), console_key.as_ptr()) };
    if !console_val.is_null() && !cf_bool_is_true(console_val) {
        return true;
    }
    false
}

/// List connected active displays, main display first.
pub(super) fn list_displays() -> Vec<DisplayInfo> {
    let mut ids = [0_u32; MAX_DISPLAYS_QUERY as usize];
    let mut count: u32 = 0;
    // SAFETY: `ids` holds `MAX_DISPLAYS_QUERY` entries and `count` receives the written count.
    let status =
        unsafe { CGGetActiveDisplayList(MAX_DISPLAYS_QUERY, ids.as_mut_ptr(), &raw mut count) };
    if status != 0 {
        return Vec::new();
    }
    let count = (count as usize).min(ids.len());
    let mut out = Vec::with_capacity(count);
    for (index, &id) in ids[..count].iter().enumerate() {
        // SAFETY: `id` was returned by `CGGetActiveDisplayList`.
        let bounds = unsafe { CGDisplayBounds(id) };
        let width = bounds.size.width.round().max(0.0) as i64;
        let height = bounds.size.height.round().max(0.0) as i64;
        if width <= 0 || height <= 0 {
            continue;
        }
        let name = if index == 0 {
            "Main Display".to_owned()
        } else {
            format!("Display {}", index + 1)
        };
        out.push(DisplayInfo {
            id: i64::from(id),
            name,
            size: ScreenSize::new(width, height),
        });
    }
    out
}

fn display_rect(display_id: u32) -> Option<DisplayRect> {
    // SAFETY: `CGDisplayBounds` returns an empty rect for invalid display IDs.
    let bounds = unsafe { CGDisplayBounds(display_id) };
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        return None;
    }
    Some(DisplayRect {
        x: bounds.origin.x,
        y: bounds.origin.y,
        width: bounds.size.width,
        height: bounds.size.height,
    })
}

fn display_pixel_size(display_id: u32) -> Option<(i64, i64)> {
    // SAFETY: `CGDisplayCopyDisplayMode` returns either null or an owned mode released below.
    let mode = unsafe { CGDisplayCopyDisplayMode(display_id) };
    if mode.is_null() {
        return None;
    }
    // SAFETY: `mode` is non-null and released immediately after reading dimensions.
    let (w, h) = unsafe {
        let w = CGDisplayModeGetPixelWidth(mode) as i64;
        let h = CGDisplayModeGetPixelHeight(mode) as i64;
        CGDisplayModeRelease(mode);
        (w, h)
    };
    (w > 0 && h > 0).then_some((w, h))
}

// ---------------------------------------------------------------------------
// Passive local-input priority monitor (pointer + keyboard + modifiers)
// ---------------------------------------------------------------------------

struct PersonWatcher {
    stop_requested: Arc<AtomicBool>,
    stop_run_loop: *mut c_void,
    join: std::thread::JoinHandle<()>,
}

// SAFETY: `CFRunLoopStop` and `CFRunLoopWakeUp` are safe to call from another thread.
unsafe impl Send for PersonWatcher {}

struct EntryObserverCtx {
    ready_tx: Option<mpsc::SyncSender<usize>>,
    stop_requested: Arc<AtomicBool>,
    run_loop_owned: Option<CfOwned>,
}

static PERSON_MOVED_AT: Mutex<Option<Instant>> = Mutex::new(None);
static PERSON_WATCHER: Mutex<Option<PersonWatcher>> = Mutex::new(None);
static ACTIVE_TAP: AtomicUsize = AtomicUsize::new(0);
static WATCHER_WANTED: AtomicBool = AtomicBool::new(false);
static WATCHER_ACTIVE: AtomicBool = AtomicBool::new(false);

extern "C" fn entry_observer_callback(_observer: *mut c_void, activity: usize, info: *mut c_void) {
    if activity != K_CF_RUN_LOOP_ENTRY || info.is_null() {
        return;
    }
    // SAFETY: `info` points to `EntryObserverCtx`, alive until after `CFRunLoopRun()` returns.
    let ctx = unsafe { &mut *info.cast::<EntryObserverCtx>() };
    let rl_ptr = ctx
        .run_loop_owned
        .as_ref()
        .map_or(null_mut(), |owned| owned.as_ptr().cast_mut());
    if ctx.stop_requested.load(Ordering::Acquire) && !rl_ptr.is_null() {
        // SAFETY: `rl_ptr` is this thread's retained run loop.
        unsafe { CFRunLoopStop(rl_ptr) };
    }
    if let Some(tx) = ctx.ready_tx.take() {
        if let Some(owned) = ctx.run_loop_owned.take() {
            let ptr = owned.as_ptr() as usize;
            if tx.send(ptr).is_ok() {
                // Ownership transfers to `PersonWatcher::stop_run_loop`.
                std::mem::forget(owned);
            }
            // Otherwise `owned` drops here and releases the retain cleanly.
        } else {
            let _ = tx.send(0);
        }
    }
}

extern "C" fn person_tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    _user_info: *mut c_void,
) -> *mut c_void {
    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
        || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
    {
        let tap = ACTIVE_TAP.load(Ordering::Acquire) as *mut c_void;
        if !tap.is_null() {
            // SAFETY: `ACTIVE_TAP` holds the watcher thread's own live tap port while its run loop runs.
            unsafe { CGEventTapEnable(tap, 1) };
        }
        return event;
    }
    if event.is_null() {
        return event;
    }
    // Ignore our own synthetic remote events.
    // SAFETY: `event` is non-null inside a `CGEventTapCallback`.
    let source_data = unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) };
    if source_data == MARK {
        return event;
    }
    // Ignore tiny mouse jitter (< 3 px total delta).
    if event_type == K_CG_EVENT_MOUSE_MOVED {
        // SAFETY: `event` is non-null inside a `CGEventTapCallback`.
        let (dx, dy) = unsafe {
            (
                CGEventGetIntegerValueField(event, K_CG_MOUSE_EVENT_DELTA_X),
                CGEventGetIntegerValueField(event, K_CG_MOUSE_EVENT_DELTA_Y),
            )
        };
        if dx.saturating_abs().saturating_add(dy.saturating_abs()) < 3 {
            return event;
        }
    }
    if let Ok(mut guard) = PERSON_MOVED_AT.lock() {
        *guard = Some(Instant::now());
    }
    event
}

pub(super) fn person_moved_at() -> Option<Instant> {
    PERSON_MOVED_AT.lock().ok().and_then(|guard| *guard)
}

/// Returns `true` when remote input must yield to the local person (or fail
/// closed because the watcher was requested but is unavailable).
pub(super) fn must_yield_to_person() -> bool {
    super::should_yield_to_person(
        WATCHER_WANTED.load(Ordering::Acquire),
        WATCHER_ACTIVE.load(Ordering::Acquire),
        person_moved_at(),
        Instant::now(),
        PERSON_PRIORITY,
    )
}

pub(super) fn watch_person(enabled: bool) {
    WATCHER_WANTED.store(enabled, Ordering::Release);
    let Ok(mut slot) = PERSON_WATCHER.lock() else {
        return;
    };
    if !enabled {
        WATCHER_ACTIVE.store(false, Ordering::Release);
        if let Some(watcher) = slot.take() {
            watcher.stop_requested.store(true, Ordering::Release);
            if !watcher.stop_run_loop.is_null() {
                // SAFETY: `stop_run_loop` was retained for the watcher lifetime; signal and wake once.
                unsafe {
                    CFRunLoopStop(watcher.stop_run_loop);
                    CFRunLoopWakeUp(watcher.stop_run_loop);
                }
            }
            let _ = watcher.join.join();
            if !watcher.stop_run_loop.is_null() {
                // SAFETY: Watcher thread has exited; release the transferred retain count.
                unsafe { CFRelease(watcher.stop_run_loop) };
            }
        }
        return;
    }
    if slot.is_some() || !is_process_trusted() {
        return;
    }
    let stop_requested = Arc::new(AtomicBool::new(false));
    let thread_stop = stop_requested.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<usize>(1);
    let Ok(join) = std::thread::Builder::new()
        .name("aere-screen-person-tap".into())
        .spawn(move || {
            let mask: u64 = (1_u64 << K_CG_EVENT_MOUSE_MOVED)
                | (1_u64 << K_CG_EVENT_LEFT_MOUSE_DOWN)
                | (1_u64 << K_CG_EVENT_LEFT_MOUSE_DRAGGED)
                | (1_u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN)
                | (1_u64 << K_CG_EVENT_RIGHT_MOUSE_DRAGGED)
                | (1_u64 << K_CG_EVENT_OTHER_MOUSE_DOWN)
                | (1_u64 << K_CG_EVENT_OTHER_MOUSE_DRAGGED)
                | (1_u64 << K_CG_EVENT_KEY_DOWN)
                | (1_u64 << K_CG_EVENT_KEY_UP)
                | (1_u64 << K_CG_EVENT_FLAGS_CHANGED)
                | (1_u64 << K_CG_EVENT_SCROLL_WHEEL);
            // SAFETY: Listen-only tap; returns null if OS denies permission.
            let tap = unsafe {
                CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    mask,
                    person_tap_callback,
                    null_mut(),
                )
            };
            let Some(tap_owned) = CfOwned::new(tap.cast::<c_void>()) else {
                let _ = ready_tx.send(0);
                return;
            };
            // SAFETY: `tap_owned` is a valid CFMachPort created above.
            let Some(source) =
                CfOwned::new(unsafe { CFMachPortCreateRunLoopSource(null(), tap, 0) })
            else {
                // SAFETY: Invalidate tap before dropping.
                unsafe { CFMachPortInvalidate(tap) };
                let _ = ready_tx.send(0);
                return;
            };
            // SAFETY: Retain current thread's run loop for cross-thread `CFRunLoopStop`.
            // Wrapped in `CfOwned` so early exit before `kCFRunLoopEntry` always releases it.
            let Some(rl_owned) = CfOwned::retain(unsafe { CFRunLoopGetCurrent() }) else {
                // SAFETY: Invalidate tap before dropping.
                unsafe { CFMachPortInvalidate(tap) };
                let _ = ready_tx.send(0);
                return;
            };
            let rl = rl_owned.as_ptr().cast_mut();
            // Acknowledge readiness ONLY from inside `kCFRunLoopEntry` so a stop
            // requested immediately after `watch_person(true)` cannot race ahead
            // of entering `CFRunLoopRun()`.
            let mut observer_ctx = EntryObserverCtx {
                ready_tx: Some(ready_tx),
                stop_requested: thread_stop.clone(),
                run_loop_owned: Some(rl_owned),
            };
            let mut cf_ctx = CFRunLoopObserverContext {
                version: 0,
                info: (&raw mut observer_ctx).cast::<c_void>(),
                retain: None,
                release: None,
                copy_description: None,
            };
            // SAFETY: `observer_ctx` outlives the observer (invalidated right after `CFRunLoopRun`).
            let Some(observer) = CfOwned::new(unsafe {
                CFRunLoopObserverCreate(
                    null(),
                    K_CF_RUN_LOOP_ENTRY,
                    0,
                    0,
                    entry_observer_callback,
                    &raw mut cf_ctx,
                )
            }) else {
                if let Some(tx) = observer_ctx.ready_tx.take() {
                    let _ = tx.send(0);
                }
                // SAFETY: Invalidate tap on early exit; `observer_ctx.run_loop_owned` drops cleanly.
                unsafe { CFMachPortInvalidate(tap) };
                return;
            };
            // SAFETY: `rl`, `source`, `observer`, and `kCFRunLoopCommonModes` are valid.
            unsafe {
                ACTIVE_TAP.store(tap as usize, Ordering::Release);
                CFRunLoopAddSource(rl, source.as_ptr().cast_mut(), kCFRunLoopCommonModes);
                CFRunLoopAddObserver(rl, observer.as_ptr().cast_mut(), kCFRunLoopCommonModes);
                CGEventTapEnable(tap, 1);
            }
            WATCHER_ACTIVE.store(true, Ordering::Release);
            if !thread_stop.load(Ordering::Acquire) {
                // SAFETY: Runs until stopped from `entry_observer_callback` or `watch_person(false)`.
                unsafe { CFRunLoopRun() };
            }
            WATCHER_ACTIVE.store(false, Ordering::Release);
            ACTIVE_TAP.store(0, Ordering::Release);
            if let Some(tx) = observer_ctx.ready_tx.take() {
                let _ = tx.send(0);
            }
            // SAFETY: Invalidate observer and tap before freeing `observer_ctx`.
            unsafe {
                CFRunLoopObserverInvalidate(observer.as_ptr().cast_mut());
                CFMachPortInvalidate(tap);
            }
            let _ = tap_owned;
        })
    else {
        return;
    };
    let rl = ready_rx.recv().unwrap_or(0) as *mut c_void;
    if rl.is_null() {
        let _ = join.join();
        return;
    }
    *slot = Some(PersonWatcher {
        stop_requested,
        stop_run_loop: rl,
        join,
    });
}

// ---------------------------------------------------------------------------
// CGEvent input injection, keyboard layout lookup, clipboard Copy, recovery
// ---------------------------------------------------------------------------

struct HandsState {
    held: ScreenModifiers,
    board_change_count: isize,
    layouts: HashMap<String, HashMap<String, (u16, bool)>>,
}

impl Default for HandsState {
    fn default() -> Self {
        Self {
            held: ScreenModifiers::NONE,
            board_change_count: 0,
            layouts: HashMap::new(),
        }
    }
}

static HANDS_STATE: OnceLock<Mutex<HandsState>> = OnceLock::new();

fn hands_state() -> &'static Mutex<HandsState> {
    HANDS_STATE.get_or_init(|| Mutex::new(HandsState::default()))
}

fn event_flags_for(mods: ScreenModifiers) -> u64 {
    let mut flags = 0_u64;
    if mods.contains(ScreenModifiers::SHIFT) {
        flags |= K_CG_EVENT_FLAG_MASK_SHIFT;
    }
    if mods.contains(ScreenModifiers::CONTROL) {
        flags |= K_CG_EVENT_FLAG_MASK_CONTROL;
    }
    if mods.contains(ScreenModifiers::OPTION) {
        flags |= K_CG_EVENT_FLAG_MASK_ALTERNATE;
    }
    if mods.contains(ScreenModifiers::COMMAND) {
        flags |= K_CG_EVENT_FLAG_MASK_COMMAND;
    }
    if mods.contains(ScreenModifiers::FUNCTION) {
        flags |= K_CG_EVENT_FLAG_MASK_SECONDARY_FN;
    }
    if mods.contains(ScreenModifiers::CAPS_LOCK) {
        flags |= K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
    }
    flags
}

fn is_arrow_key(code: u16) -> bool {
    matches!(
        code,
        VK_LEFT_ARROW | VK_RIGHT_ARROW | VK_DOWN_ARROW | VK_UP_ARROW
    )
}

fn cg_mouse_button(button: ScreenButton) -> u32 {
    match button {
        ScreenButton::Left => K_CG_MOUSE_BUTTON_LEFT,
        ScreenButton::Right => K_CG_MOUSE_BUTTON_RIGHT,
        ScreenButton::Middle => K_CG_MOUSE_BUTTON_CENTER,
    }
}

fn create_private_source() -> Option<CfOwned> {
    // SAFETY: `CGEventSourceCreate` returns null or an owned CoreFoundation object.
    let raw = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE) };
    let owned = CfOwned::new(raw)?;
    // SAFETY: `owned` is a valid non-null `CGEventSourceRef`.
    unsafe { CGEventSourceSetUserData(raw, MARK) };
    Some(owned)
}

fn send_event(event: *mut c_void) -> bool {
    if event.is_null() {
        return false;
    }
    // SAFETY: `event` is non-null; stamp `MARK` before posting to HID tap.
    unsafe {
        CGEventSetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA, MARK);
        CGEventPost(K_CG_HID_EVENT_TAP, event);
    }
    true
}

fn post_key(source: *const c_void, code: u16, is_down: bool, flags: u64) -> bool {
    // SAFETY: `source` is valid or null; created event is checked non-null and released.
    let Some(event) =
        CfOwned::new(unsafe { CGEventCreateKeyboardEvent(source, code, u8::from(is_down)) })
    else {
        return false;
    };
    let own = if is_arrow_key(code) {
        K_CG_EVENT_FLAG_MASK_NUMERIC_PAD | K_CG_EVENT_FLAG_MASK_SECONDARY_FN
    } else {
        0
    };
    // SAFETY: `event` is a valid owned `CGEventRef`.
    unsafe { CGEventSetFlags(event.as_ptr().cast_mut(), flags | own) };
    send_event(event.as_ptr().cast_mut())
}

fn post_key_pair(source: *const c_void, code: u16, flags: u64) -> bool {
    let down_ok = post_key(source, code, true, flags);
    if !down_ok {
        return false;
    }
    post_key(source, code, false, flags)
}

fn post_unicode(source: *const c_void, text: &str, held_flags: u64) -> bool {
    let mut all_ok = true;
    for (line_idx, line) in text.split('\n').enumerate() {
        if line_idx > 0 {
            all_ok &= post_key_pair(source, VK_RETURN, held_flags);
        }
        for (part_idx, part) in line.split('\t').enumerate() {
            if part_idx > 0 {
                all_ok &= post_key_pair(source, VK_TAB, held_flags);
            }
            for chunk in super::split_unicode_chunks(part, MAX_UNICODE_EVENT_UNITS) {
                for is_down in [true, false] {
                    // SAFETY: `source` is valid or null; created event is checked non-null and released.
                    match CfOwned::new(unsafe {
                        CGEventCreateKeyboardEvent(source, 0, u8::from(is_down))
                    }) {
                        Some(event) => {
                            // SAFETY: `event` is valid and `chunk` lives across `CGEventKeyboardSetUnicodeString`.
                            unsafe {
                                CGEventKeyboardSetUnicodeString(
                                    event.as_ptr().cast_mut(),
                                    chunk.len(),
                                    chunk.as_ptr(),
                                );
                                CGEventSetFlags(event.as_ptr().cast_mut(), 0);
                            }
                            all_ok &= send_event(event.as_ptr().cast_mut());
                        }
                        None => all_ok = false,
                    }
                }
            }
        }
    }
    all_ok
}

fn translate_key(code: u16, shift: bool, layout_bytes: &[u8]) -> Option<String> {
    let mut dead_key: u32 = 0;
    let mut actual_len: usize = 0;
    let mut chars = [0_u16; 4];
    let mods = if shift { SHIFT_KEY_MODIFIER_STATE } else { 0 };
    // SAFETY: `layout_bytes` is a valid Carbon UCKeyboardLayout buffer kept alive for this call.
    let status = unsafe {
        UCKeyTranslate(
            layout_bytes.as_ptr().cast::<c_void>(),
            code,
            K_UC_KEY_ACTION_DOWN,
            mods,
            u32::from(LMGetKbdType()),
            K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
            &raw mut dead_key,
            chars.len(),
            &raw mut actual_len,
            chars.as_mut_ptr(),
        )
    };
    if status != 0 || actual_len == 0 || actual_len > chars.len() {
        return None;
    }
    String::from_utf16(&chars[..actual_len]).ok()
}

fn lookup_letter_key(letter: &str, state: &mut HandsState) -> Option<(u16, bool)> {
    // SAFETY: Both TIS functions return null or owned CF references released by `CfOwned`.
    let sources = [
        CfOwned::new(unsafe { TISCopyCurrentKeyboardLayoutInputSource() }),
        CfOwned::new(unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() }),
    ];
    for source in sources.into_iter().flatten() {
        // SAFETY: `source` is valid; property keys are immortal Carbon globals.
        let id_ptr =
            unsafe { TISGetInputSourceProperty(source.as_ptr(), kTISPropertyInputSourceID) };
        let id = cf_string_to_rust(id_ptr).unwrap_or_default();
        if let Some(table) = state.layouts.get(&id) {
            if let Some(&hit) = table.get(letter) {
                return Some(hit);
            }
            continue;
        }
        // SAFETY: `source` is valid; returned CFData is unretained and valid during this call.
        let data_ptr =
            unsafe { TISGetInputSourceProperty(source.as_ptr(), kTISPropertyUnicodeKeyLayoutData) };
        if data_ptr.is_null() {
            continue;
        }
        // SAFETY: `data_ptr` is a non-null CFDataRef owned by the input source.
        let bytes = unsafe {
            let len = CFDataGetLength(data_ptr);
            let ptr = CFDataGetBytePtr(data_ptr);
            if len <= 0 || ptr.is_null() {
                continue;
            }
            std::slice::from_raw_parts(ptr, len as usize)
        };
        let mut table = HashMap::new();
        for needs_shift in [false, true] {
            for code in 0_u16..128 {
                if let Some(ch) = translate_key(code, needs_shift, bytes) {
                    table.entry(ch).or_insert((code, needs_shift));
                }
            }
        }
        let hit = table.get(letter).copied();
        state.layouts.insert(id, table);
        if hit.is_some() {
            return hit;
        }
    }
    None
}

fn modifier_flag_for_vk(code: u16) -> Option<ScreenModifiers> {
    match code {
        VK_SHIFT => Some(ScreenModifiers::SHIFT),
        VK_CONTROL => Some(ScreenModifiers::CONTROL),
        VK_OPTION => Some(ScreenModifiers::OPTION),
        VK_COMMAND => Some(ScreenModifiers::COMMAND),
        VK_FUNCTION => Some(ScreenModifiers::FUNCTION),
        _ => None,
    }
}

/// Resolve an action's backend-generated recovery keys and layout-dependent virtual key ONCE
/// before journaling so the persisted snapshot and executed events are guaranteed identical.
pub(super) fn prepare_act(act: HandAct) -> PreparedAct {
    let mut keys = Vec::new();
    let mut add = |code: u16| {
        if code < 128 && !keys.contains(&code) {
            keys.push(code);
        }
    };
    let mut resolved_key = None;
    match &act {
        HandAct::Text(text) => {
            if text.contains('\n') {
                add(VK_RETURN);
            }
            if text.contains('\t') {
                add(VK_TAB);
            }
            if text.chars().any(|ch| ch != '\n' && ch != '\t') {
                add(0);
            }
        }
        HandAct::Letter(letter) => {
            let hit = hands_state()
                .lock()
                .ok()
                .and_then(|mut state| lookup_letter_key(letter, &mut state));
            if let Some((code, needs_shift)) = hit {
                resolved_key = Some((code, needs_shift));
                add(code);
            } else {
                if letter.contains('\n') {
                    add(VK_RETURN);
                }
                if letter.contains('\t') {
                    add(VK_TAB);
                }
                if letter.chars().any(|ch| ch != '\n' && ch != '\t') {
                    add(0);
                }
            }
        }
        HandAct::Copy => {
            let code = hands_state()
                .lock()
                .ok()
                .and_then(|mut state| lookup_letter_key("c", &mut state).map(|(code, _)| code))
                .unwrap_or(VK_ANSI_C);
            resolved_key = Some((code, false));
            add(code);
        }
        HandAct::Paste { .. } => {
            let code = hands_state()
                .lock()
                .ok()
                .and_then(|mut state| lookup_letter_key("v", &mut state).map(|(code, _)| code))
                .unwrap_or(VK_ANSI_V);
            resolved_key = Some((code, false));
            add(code);
        }
        HandAct::Move { .. }
        | HandAct::Button { .. }
        | HandAct::Scroll { .. }
        | HandAct::Key { .. }
        | HandAct::Modifiers(_) => {}
    }
    keys.sort_unstable();
    PreparedAct {
        act,
        generated_keys: keys,
        resolved_key,
    }
}

fn pasteboard_instance() -> Option<*mut c_void> {
    // SAFETY: `NSPasteboard` is a standard AppKit class; `generalPasteboard` returns a shared instance.
    unsafe {
        let cls = objc_getClass(c"NSPasteboard".as_ptr());
        if cls.is_null() {
            return None;
        }
        let sel = sel_registerName(c"generalPasteboard".as_ptr());
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let pb = f(cls, sel);
        (!pb.is_null()).then_some(pb)
    }
}

fn pasteboard_change_count_of(pb: *mut c_void) -> isize {
    // SAFETY: `pb` is a valid `NSPasteboard` instance; `changeCount` returns `NSInteger`.
    unsafe {
        let sel = sel_registerName(c"changeCount".as_ptr());
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            std::mem::transmute(objc_msgSend as *const ());
        f(pb, sel)
    }
}

fn pasteboard_change_count() -> Option<isize> {
    pasteboard_instance().map(pasteboard_change_count_of)
}

fn pasteboard_is_secret(pb: *mut c_void) -> bool {
    // SAFETY: `pb` is a valid `NSPasteboard`; check concealed/transient/auto-generated types.
    unsafe {
        let types_sel = sel_registerName(c"types".as_ptr());
        let msg_obj: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let types = msg_obj(pb, types_sel);
        if types.is_null() {
            return false;
        }
        let count = CFArrayGetCount(types);
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(types, i);
            if matches!(
                cf_string_to_rust(item).as_deref(),
                Some(
                    "org.nspasteboard.ConcealedType"
                        | "org.nspasteboard.TransientType"
                        | "org.nspasteboard.AutoGeneratedType"
                )
            ) {
                return true;
            }
        }
        false
    }
}

fn pasteboard_read_checked(
    before: isize,
    started_at: Instant,
) -> (super::ClipDecision, Option<String>) {
    let local_intervened_before =
        must_yield_to_person() || person_moved_at().is_some_and(|at| at >= started_at);
    let Some(pb) = pasteboard_instance() else {
        return (super::ClipDecision::Discard, None);
    };
    let count_before_read = pasteboard_change_count_of(pb);
    if count_before_read == before {
        let local_intervened_after =
            must_yield_to_person() || person_moved_at().is_some_and(|at| at >= started_at);
        return (
            super::clipboard_read_decision(
                before,
                count_before_read,
                count_before_read,
                false,
                local_intervened_before,
                local_intervened_after,
            ),
            None,
        );
    }
    let is_secret = pasteboard_is_secret(pb);
    let text = if is_secret {
        None
    } else if let Some(key) = cf_string("public.utf8-plain-text") {
        // SAFETY: `pb` is a valid `NSPasteboard` and `key` is a valid `CFStringRef`/`NSString *`.
        unsafe {
            let sel = sel_registerName(c"stringForType:".as_ptr());
            let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            cf_string_to_rust(f(pb, sel, key.as_ptr()))
        }
    } else {
        None
    };
    let count_after_read = pasteboard_change_count_of(pb);
    let local_intervened_after =
        must_yield_to_person() || person_moved_at().is_some_and(|at| at >= started_at);
    let decision = super::clipboard_read_decision(
        before,
        count_before_read,
        count_after_read,
        is_secret,
        local_intervened_before,
        local_intervened_after,
    );
    match decision {
        super::ClipDecision::Accept => (decision, text),
        super::ClipDecision::Wait | super::ClipDecision::Discard => (decision, None),
    }
}

fn pasteboard_write_string(text: &str) -> Option<isize> {
    let pb = pasteboard_instance()?;
    let value = cf_string(text)?;
    let key = cf_string("public.utf8-plain-text")?;
    // SAFETY: `pb`, `value`, and `key` are valid non-null Foundation/CoreFoundation objects.
    unsafe {
        let clear_sel = sel_registerName(c"clearContents".as_ptr());
        let clear_fn: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            std::mem::transmute(objc_msgSend as *const ());
        let _ = clear_fn(pb, clear_sel);
        let set_sel = sel_registerName(c"setString:forType:".as_ptr());
        let set_fn: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *const c_void,
            *const c_void,
        ) -> u8 = std::mem::transmute(objc_msgSend as *const ());
        let _ = set_fn(pb, set_sel, value.as_ptr(), key.as_ptr());
    }
    pasteboard_change_count()
}

fn command_combo_resolved(source: *const c_void, key: u16, state: &HandsState) -> bool {
    let flags = event_flags_for(state.held) | K_CG_EVENT_FLAG_MASK_COMMAND;
    post_key_pair(source, key, flags)
}

/// Submit one already-validated action to CoreGraphics.
/// Returns `true` only if every required event was created and posted.
pub(super) fn perform_act(display: i64, act: HandAct) -> bool {
    let prepared = prepare_act(act);
    perform_prepared(display, &prepared)
}

/// Submit one previously prepared action to CoreGraphics, reusing its resolved
/// layout key verbatim so posted events always match the write-ahead journal.
pub(super) fn perform_prepared(display: i64, prepared: &PreparedAct) -> bool {
    let Ok(display_id) = u32::try_from(display) else {
        return false;
    };
    let Some(rect) = display_rect(display_id) else {
        return false;
    };
    let Some(source) = create_private_source() else {
        return false;
    };
    let Ok(mut state) = hands_state().lock() else {
        return false;
    };
    let flags = event_flags_for(state.held);
    match &prepared.act {
        HandAct::Move { point, held } => {
            let (x, y) = super::clamp_display_point(*point, rect);
            let event_type = match held {
                None => K_CG_EVENT_MOUSE_MOVED,
                Some(ScreenButton::Left) => K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                Some(ScreenButton::Right) => K_CG_EVENT_RIGHT_MOUSE_DRAGGED,
                Some(ScreenButton::Middle) => K_CG_EVENT_OTHER_MOUSE_DRAGGED,
            };
            let button = cg_mouse_button(held.unwrap_or(ScreenButton::Left));
            // SAFETY: `source` is valid; event is checked non-null and released via `CfOwned`.
            let Some(event) = CfOwned::new(unsafe {
                CGEventCreateMouseEvent(source.as_ptr(), event_type, CGPoint { x, y }, button)
            }) else {
                return false;
            };
            // SAFETY: `event` is a valid owned `CGEventRef`.
            unsafe { CGEventSetFlags(event.as_ptr().cast_mut(), flags) };
            send_event(event.as_ptr().cast_mut())
        }
        HandAct::Button {
            button,
            is_down,
            count,
            at,
        } => {
            let (x, y) = super::clamp_display_point(*at, rect);
            let event_type = match (*button, *is_down) {
                (ScreenButton::Left, true) => K_CG_EVENT_LEFT_MOUSE_DOWN,
                (ScreenButton::Left, false) => K_CG_EVENT_LEFT_MOUSE_UP,
                (ScreenButton::Right, true) => K_CG_EVENT_RIGHT_MOUSE_DOWN,
                (ScreenButton::Right, false) => K_CG_EVENT_RIGHT_MOUSE_UP,
                (ScreenButton::Middle, true) => K_CG_EVENT_OTHER_MOUSE_DOWN,
                (ScreenButton::Middle, false) => K_CG_EVENT_OTHER_MOUSE_UP,
            };
            // SAFETY: `source` is valid; event is checked non-null and released via `CfOwned`.
            let Some(event) = CfOwned::new(unsafe {
                CGEventCreateMouseEvent(
                    source.as_ptr(),
                    event_type,
                    CGPoint { x, y },
                    cg_mouse_button(*button),
                )
            }) else {
                return false;
            };
            // SAFETY: `event` is a valid owned `CGEventRef`.
            unsafe {
                CGEventSetIntegerValueField(
                    event.as_ptr().cast_mut(),
                    K_CG_MOUSE_EVENT_CLICK_STATE,
                    (*count).clamp(1, 3),
                );
                CGEventSetFlags(event.as_ptr().cast_mut(), flags);
            }
            send_event(event.as_ptr().cast_mut())
        }
        HandAct::Scroll { x, y } => {
            let wx = (*x).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            let wy = (*y).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            // SAFETY: `source` is valid; event is checked non-null and released via `CfOwned`.
            let Some(event) = CfOwned::new(unsafe {
                CGEventCreateScrollWheelEvent2(
                    source.as_ptr(),
                    K_CG_SCROLL_EVENT_UNIT_PIXEL,
                    2,
                    wy,
                    wx,
                    0,
                )
            }) else {
                return false;
            };
            // SAFETY: `event` is a valid owned `CGEventRef`.
            unsafe { CGEventSetFlags(event.as_ptr().cast_mut(), flags) };
            send_event(event.as_ptr().cast_mut())
        }
        HandAct::Key { code, is_down } => {
            if *code >= 128 {
                return false;
            }
            let ok = post_key(source.as_ptr(), *code, *is_down, flags);
            if ok
                && !*is_down
                && let Some(flag) = modifier_flag_for_vk(*code)
            {
                state.held = ScreenModifiers(state.held.0 & !flag.0);
            }
            ok
        }
        HandAct::Modifiers(next) => {
            let next = next.intersection(ScreenModifiers::ALL);
            let mapping = [
                (ScreenModifiers::SHIFT, VK_SHIFT),
                (ScreenModifiers::CONTROL, VK_CONTROL),
                (ScreenModifiers::OPTION, VK_OPTION),
                (ScreenModifiers::COMMAND, VK_COMMAND),
                (ScreenModifiers::FUNCTION, VK_FUNCTION),
            ];
            let prev = state.held;
            let mut next_held = prev;
            if next.contains(ScreenModifiers::CAPS_LOCK) {
                next_held = next_held.union(ScreenModifiers::CAPS_LOCK);
            } else {
                next_held = ScreenModifiers(next_held.0 & !ScreenModifiers::CAPS_LOCK.0);
            }
            let next_flags = event_flags_for(next);
            let mut all_ok = true;
            for (flag, key_code) in mapping {
                let want_down = next.contains(flag);
                if prev.contains(flag) != want_down {
                    if post_key(source.as_ptr(), key_code, want_down, next_flags) {
                        if want_down {
                            next_held = next_held.union(flag);
                        } else {
                            next_held = ScreenModifiers(next_held.0 & !flag.0);
                        }
                    } else {
                        all_ok = false;
                    }
                }
            }
            state.held = next_held;
            all_ok
        }
        HandAct::Text(text) => post_unicode(source.as_ptr(), text, flags),
        HandAct::Letter(letter) => {
            if let Some((key_code, needs_shift)) = prepared.resolved_key {
                let extra = if needs_shift {
                    K_CG_EVENT_FLAG_MASK_SHIFT
                } else {
                    0
                };
                post_key_pair(source.as_ptr(), key_code, flags | extra)
            } else {
                post_unicode(source.as_ptr(), letter, flags)
            }
        }
        HandAct::Copy => {
            let key = prepared.resolved_key.map_or(VK_ANSI_C, |(code, _)| code);
            command_combo_resolved(source.as_ptr(), key, &state)
        }
        HandAct::Paste { text, yields } => {
            let current = pasteboard_change_count().unwrap_or(0);
            if (!*yields || current == state.board_change_count)
                && let Some(updated) = pasteboard_write_string(text)
            {
                state.board_change_count = updated;
            }
            let key = prepared.resolved_key.map_or(VK_ANSI_V, |(code, _)| code);
            command_combo_resolved(source.as_ptr(), key, &state)
        }
    }
}

/// Trigger synthetic `⌘C` and poll for an attributable, non-secret clipboard change.
///
/// Injection runs inside `gate.try_inject(...)` so authorization revocation or share
/// teardown calling `gate.cancel()` prevents late key-down posting.
///
/// Note: macOS `NSPasteboard` carries no source-PID metadata on clipboard items,
/// so a single external write occurring with no local activity cannot be
/// cryptographically distinguished from our Copy. Attribution fails closed on
/// multi-write bursts (`changeCount != before + 1`), mid-read changes,
/// `ConcealedType` / `TransientType` / `AutoGeneratedType`, watcher loss, and
/// local activity before or during the read.
pub(super) async fn copy_selection_prepared(
    display: i64,
    resolved_key: Option<(u16, bool)>,
    gate: Arc<CopyGate>,
) -> Option<String> {
    if u32::try_from(display).is_err() {
        return None;
    }
    let (before, started_at) = gate.try_inject(|| {
        // Recheck live authorization and local-input priority right at injection time.
        if !is_process_trusted() || is_session_locked() || must_yield_to_person() {
            return None;
        }
        let before = pasteboard_change_count()?;
        let started_at = Instant::now();
        let source = create_private_source()?;
        let state = hands_state().lock().ok()?;
        let key = resolved_key.map_or(VK_ANSI_C, |(code, _)| code);
        if !command_combo_resolved(source.as_ptr(), key, &state) {
            return None;
        }
        Some((before, started_at))
    })??;
    for _ in 0..COPY_POLL_ATTEMPTS {
        tokio::time::sleep(COPY_POLL_INTERVAL).await;
        if !is_process_trusted() || is_session_locked() || must_yield_to_person() {
            return None;
        }
        let (decision, text) = pasteboard_read_checked(before, started_at);
        match decision {
            super::ClipDecision::Wait => continue,
            super::ClipDecision::Accept => return text,
            super::ClipDecision::Discard => return None,
        }
    }
    None
}

/// Release any mouse buttons, modifiers, or keys left down by a crashed run.
/// Returns `true` only if every release event was created and posted.
pub(super) fn release_leftovers(held: &HandsHeld) -> bool {
    let Some(source) = create_private_source() else {
        return false;
    };
    let location = {
        // SAFETY: `CGEventCreate(null)` returns null or an owned event; read its cursor point.
        match CfOwned::new(unsafe { CGEventCreate(null()) }) {
            // SAFETY: `current` is a valid non-null `CGEventRef`.
            Some(current) => unsafe { CGEventGetLocation(current.as_ptr()) },
            None => CGPoint { x: 0.0, y: 0.0 },
        }
    };
    let (buttons, keys) = super::held_release_plan(held);
    let mut all_ok = true;
    for button in buttons {
        let (event_type, cg_button) = match button {
            ScreenButton::Left => (K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT),
            ScreenButton::Right => (K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT),
            ScreenButton::Middle => (K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER),
        };
        // SAFETY: `source` is valid; created event is checked non-null and released via `CfOwned`.
        match CfOwned::new(unsafe {
            CGEventCreateMouseEvent(source.as_ptr(), event_type, location, cg_button)
        }) {
            Some(event) => {
                // SAFETY: `event` is a valid owned `CGEventRef`.
                unsafe { CGEventSetFlags(event.as_ptr().cast_mut(), 0) };
                all_ok &= send_event(event.as_ptr().cast_mut());
            }
            None => all_ok = false,
        }
    }
    for key_code in keys {
        all_ok &= post_key(source.as_ptr(), key_code, false, 0);
    }
    if all_ok && let Ok(mut state) = hands_state().lock() {
        state.held = ScreenModifiers::NONE;
    }
    all_ok
}

// ---------------------------------------------------------------------------
// ScreenCaptureKit + VideoToolbox H.264 encoder
// ---------------------------------------------------------------------------

#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
    copy: extern "C" fn(dst: *mut c_void, src: *const c_void),
    dispose: extern "C" fn(src: *const c_void),
}

static CAMERA_BLOCK_DESCRIPTOR: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<ArcBlock<CameraHandle>>(),
    copy: block_copy::<CameraHandle>,
    dispose: block_dispose::<CameraHandle>,
};

#[repr(C)]
struct ArcBlock<C> {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    descriptor: *const BlockDescriptor,
    ctx: *const C,
}

extern "C" fn block_copy<C>(dst: *mut c_void, src: *const c_void) {
    // SAFETY: Clang Blocks runtime invokes `copy` with valid pointers to `ArcBlock<C>`.
    unsafe {
        let dst = dst.cast::<ArcBlock<C>>();
        let src = src.cast::<ArcBlock<C>>();
        let ptr = (*src).ctx;
        if !ptr.is_null() {
            Arc::increment_strong_count(ptr);
        }
        (*dst).ctx = ptr;
    }
}

extern "C" fn block_dispose<C>(src: *const c_void) {
    // SAFETY: Clang Blocks runtime invokes `dispose` exactly once per copied block.
    unsafe {
        let src = src.cast::<ArcBlock<C>>();
        let ptr = (*src).ctx;
        if !ptr.is_null() {
            drop(Arc::from_raw(ptr));
        }
    }
}

fn with_camera_block<R>(
    ctx: Arc<CameraHandle>,
    invoke: *const c_void,
    call: impl FnOnce(*const c_void) -> R,
) -> R {
    let raw_ctx = Arc::into_raw(ctx);
    let block = ArcBlock {
        // `_NSConcreteStackBlock` is an immortal libSystem symbol.
        isa: &raw const _NSConcreteStackBlock,
        flags: BLOCK_HAS_COPY_DISPOSE,
        reserved: 0,
        invoke,
        descriptor: &raw const CAMERA_BLOCK_DESCRIPTOR,
        ctx: raw_ctx,
    };
    let result = call((&raw const block).cast::<c_void>());
    // SAFETY: Release the stack block's initial reference; any copy kept by Objective-C
    // incremented the strong count in `block_copy` and references the `'static` descriptor.
    unsafe { drop(Arc::from_raw(raw_ctx)) };
    result
}

/// Callback-only state shared with `vt_output_callback`.
///
/// Strict deadlock invariant: `vt_output_callback` ONLY locks `CallbackState`
/// and NEVER locks `CameraState`, `lifecycle_lock`, or `encoder_slot`, and
/// NEVER drops/flushes/invalidates `MacEncoder`.
struct CallbackState {
    encoder_id: u64,
    frame_size: ScreenSize,
    is_over: bool,
    is_encoding: bool,
    encoder_failed: bool,
    waiter: Option<oneshot::Sender<Option<Picture>>>,
}

struct EncoderCallbackCtx {
    callback_state: Arc<Mutex<CallbackState>>,
    encoder_id: u64,
}

struct MacEncoder {
    session: *mut c_void,
    ctx_ptr: *mut EncoderCallbackCtx,
    size: ScreenSize,
    rate: f64,
    needs_whole: bool,
    holds_back: bool,
    last_time: CMTime,
}

// SAFETY: Access to `MacEncoder` is serialized by `CameraHandle::encoder_slot`.
unsafe impl Send for MacEncoder {}

impl MacEncoder {
    fn new(
        size: ScreenSize,
        rate: f64,
        encoder_id: u64,
        callback_state: Arc<Mutex<CallbackState>>,
    ) -> Option<Self> {
        let width = i32::try_from(size.width).ok()?;
        let height = i32::try_from(size.height).ok()?;
        if width < 2 || height < 2 {
            return None;
        }
        let ctx_ptr = Box::into_raw(Box::new(EncoderCallbackCtx {
            callback_state,
            encoder_id,
        }));
        let make = |low_latency: bool| -> *mut c_void {
            let spec = if low_latency {
                // SAFETY: Both constants are immortal framework globals.
                unsafe {
                    cf_single_dict(
                        kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                        kCFBooleanTrue,
                    )
                }
            } else {
                None
            };
            let mut session: *mut c_void = null_mut();
            // SAFETY: Valid dimensions, callback function pointer, and live `ctx_ptr`.
            let status = unsafe {
                VTCompressionSessionCreate(
                    null(),
                    width,
                    height,
                    K_CM_VIDEO_CODEC_TYPE_H264,
                    spec.as_ref().map_or(null(), CfOwned::as_ptr),
                    null(),
                    null(),
                    vt_output_callback,
                    ctx_ptr.cast::<c_void>(),
                    &raw mut session,
                )
            };
            if status == 0 { session } else { null_mut() }
        };
        let mut session = make(true);
        let holds_back = if session.is_null() {
            session = make(false);
            true
        } else {
            false
        };
        if session.is_null() {
            // SAFETY: No session was created, so no callback holds `ctx_ptr`.
            unsafe { drop(Box::from_raw(ctx_ptr)) };
            return None;
        }
        let encoder = Self {
            session,
            ctx_ptr,
            size,
            rate,
            needs_whole: true,
            holds_back,
            last_time: CMTime {
                value: 0,
                timescale: 1_000,
                flags: K_CM_TIME_FLAGS_VALID,
                epoch: 0,
            },
        };
        encoder.configure();
        Some(encoder)
    }

    fn configure(&self) {
        let fps = cf_number_i32(ScreenPace::MOST as i32);
        let max_gop = cf_number_i32(i32::MAX);
        // SAFETY: `self.session` is valid and all VideoToolbox keys/values are valid CF objects.
        unsafe {
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_RealTime,
                kCFBooleanTrue,
            );
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_High_AutoLevel,
            );
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
            );
            if let Some(fps) = &fps {
                let _ = VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_ExpectedFrameRate,
                    fps.as_ptr(),
                );
            }
            if let Some(max_gop) = &max_gop {
                let _ = VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    max_gop.as_ptr(),
                );
            }
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_ColorPrimaries,
                kCVImageBufferColorPrimaries_ITU_R_709_2,
            );
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_TransferFunction,
                kCVImageBufferTransferFunction_ITU_R_709_2,
            );
            let _ = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_YCbCrMatrix,
                kCVImageBufferYCbCrMatrix_ITU_R_709_2,
            );
        }
        self.set_rate(self.rate);
        // SAFETY: `self.session` is a valid configured `VTCompressionSessionRef`.
        unsafe {
            let _ = VTCompressionSessionPrepareToEncodeFrames(self.session);
        }
    }

    fn set_rate(&self, rate: f64) {
        let clamped = rate.clamp(ScreenPace::LEAST, 40_000_000.0) as i32;
        if let Some(num) = cf_number_i32(clamped) {
            // SAFETY: `self.session` and `num` are valid.
            unsafe {
                let _ = VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_AverageBitRate,
                    num.as_ptr(),
                );
            }
        }
    }

    fn encode(&mut self, pixel_buffer: *const c_void) -> bool {
        // SAFETY: `CMClockGetHostTimeClock` returns an immortal host clock; `CMClockGetTime` reads it.
        let mut pts = unsafe { CMClockGetTime(CMClockGetHostTimeClock()) };
        // SAFETY: Pure value comparison on valid `CMTime` structs.
        if unsafe { CMTimeCompare(pts, self.last_time) } <= 0 {
            let step = CMTime {
                value: 1,
                timescale: 1_000,
                flags: K_CM_TIME_FLAGS_VALID,
                epoch: 0,
            };
            // SAFETY: Pure value computation on valid `CMTime` structs.
            pts = unsafe { CMTimeAdd(self.last_time, step) };
        }
        self.last_time = pts;
        let options = if self.needs_whole {
            // SAFETY: Both constants are immortal framework globals.
            unsafe { cf_single_dict(kVTEncodeFrameOptionKey_ForceKeyFrame, kCFBooleanTrue) }
        } else {
            None
        };
        let mut flags: u32 = 0;
        // SAFETY: `self.session` and `pixel_buffer` are valid; neither `CameraState` nor
        // `CallbackState` lock is held while encoding or flushing frames.
        let status = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                pixel_buffer.cast_mut(),
                pts,
                kCMTimeInvalid,
                options.as_ref().map_or(null(), CfOwned::as_ptr),
                null_mut(),
                &raw mut flags,
            )
        };
        if status == 0 {
            self.needs_whole = false;
            if self.holds_back {
                // SAFETY: Neither `CameraState` nor `CallbackState` lock is held during flush.
                unsafe {
                    let _ = VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid);
                }
            }
            true
        } else {
            false
        }
    }
}

impl Drop for MacEncoder {
    fn drop(&mut self) {
        if !self.session.is_null() {
            // SAFETY: Caller guarantees no locks (`CameraState`, `CallbackState`, `encoder_slot`)
            // are held and we are not on the VideoToolbox callback stack.
            unsafe {
                let _ = VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid);
                VTCompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            self.session = null_mut();
        }
        if !self.ctx_ptr.is_null() {
            // SAFETY: Session is invalidated above, so no callback can dereference `ctx_ptr`.
            unsafe { drop(Box::from_raw(self.ctx_ptr)) };
            self.ctx_ptr = null_mut();
        }
    }
}

fn encoded_sample_to_picture(sample: *const c_void, size: ScreenSize) -> Option<Picture> {
    if sample.is_null() {
        return None;
    }
    // SAFETY: `sample` is a non-null `CMSampleBufferRef` inside the VideoToolbox callback.
    let block = unsafe { CMSampleBufferGetDataBuffer(sample) };
    if block.is_null() {
        return None;
    }
    // SAFETY: `block` is non-null.
    let len = unsafe { CMBlockBufferGetDataLength(block) };
    if len == 0 || len > Picture::MAX_BYTES {
        return None;
    }
    let mut bytes = vec![0_u8; len];
    // SAFETY: `bytes` has exact length `len`.
    let status = unsafe { CMBlockBufferCopyDataBytes(block, 0, len, bytes.as_mut_ptr().cast()) };
    if status != 0 {
        return None;
    }
    let mut units = Picture::units_of(&bytes)?;
    if units.is_empty() {
        return None;
    }
    let mut is_whole = true;
    // SAFETY: `sample` is valid; inspect sample attachment dictionary for `NotSync`.
    let attachments = unsafe { CMSampleBufferGetSampleAttachmentsArray(sample, 0) };
    if !attachments.is_null() {
        // SAFETY: `attachments` is non-null.
        let count = unsafe { CFArrayGetCount(attachments) };
        if count > 0 {
            // SAFETY: Index 0 is within bounds checked above.
            let first = unsafe { CFArrayGetValueAtIndex(attachments, 0) };
            if !first.is_null() {
                // SAFETY: `first` is a CFDictionaryRef and `kCMSampleAttachmentKey_NotSync` is an immortal global.
                let not_sync =
                    unsafe { CFDictionaryGetValue(first, kCMSampleAttachmentKey_NotSync) };
                if cf_bool_is_true(not_sync) {
                    is_whole = false;
                }
            }
        }
    }
    if is_whole {
        // SAFETY: `sample` is valid; extract SPS (0) and PPS (1) for IDR keyframes.
        let format = unsafe { CMSampleBufferGetFormatDescription(sample) };
        if format.is_null() {
            return None;
        }
        let mut params = Vec::with_capacity(2);
        for index in 0..2 {
            let mut ptr: *const u8 = null();
            let mut param_len: usize = 0;
            // SAFETY: `format` is non-null; output pointers are valid stack locals.
            let status = unsafe {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format,
                    index,
                    &raw mut ptr,
                    &raw mut param_len,
                    null_mut(),
                    null_mut(),
                )
            };
            if status != 0 || ptr.is_null() || param_len == 0 || param_len > Picture::MAX_BYTES {
                return None;
            }
            // SAFETY: `ptr` points to `param_len` valid bytes owned by `format` during this call.
            params.push(unsafe { std::slice::from_raw_parts(ptr, param_len) }.to_vec());
        }
        params.extend(units);
        units = params;
    }
    // Verify combined parameter sets + slice units fit final wire limits.
    if !super::units_fit_picture_limits(&units, Picture::MAX_UNITS, Picture::MAX_BYTES) {
        return None;
    }
    Some(Picture {
        is_whole,
        size,
        units,
    })
}

extern "C" fn vt_output_callback(
    output_callback_ref_con: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: i32,
    _info_flags: u32,
    sample_buffer: *mut c_void,
) {
    if output_callback_ref_con.is_null() {
        return;
    }
    // SAFETY: `output_callback_ref_con` points to `EncoderCallbackCtx`, kept alive until after
    // `VTCompressionSessionInvalidate` completes in `MacEncoder::drop` (outside this callback).
    let ctx = unsafe { &*output_callback_ref_con.cast::<EncoderCallbackCtx>() };
    let Ok(mut cb) = ctx.callback_state.lock() else {
        return;
    };
    if cb.is_over || cb.encoder_id != ctx.encoder_id {
        return;
    }
    let picture = if status == 0 {
        encoded_sample_to_picture(sample_buffer, cb.frame_size)
    } else {
        None
    };
    cb.is_encoding = false;
    if picture.is_none() {
        // Defer encoder teardown to `try_encode_latest` / `end()` so we never
        // flush or invalidate a VideoToolbox session on its own callback stack.
        cb.encoder_failed = true;
    }
    if let Some(waiter) = cb.waiter.take() {
        let _ = waiter.send(picture);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamPhase {
    Starting,
    Ready,
    Running,
    Stopping,
}

struct CameraState {
    display_id: u32,
    size: ScreenSize,
    rate: f64,
    phase: StreamPhase,
    is_over: bool,
    is_new: bool,
    is_asked: bool,
    next_encoder_id: u64,
    newest: Option<CfOwned>,
    stream: Option<ObjOwned>,
    queue: Option<DispatchQueue>,
    delegate: Option<ObjOwned>,
    stopped_tx: watch::Sender<Option<bool>>,
}

impl CameraState {
    fn signal_stopped(&mut self, is_stopped: bool) {
        if self.stopped_tx.borrow().is_none() {
            let _ = self.stopped_tx.send(Some(is_stopped));
        }
    }
}

/// Shared capture handle separating stream lifecycle, callback publication, and encoder teardown.
///
/// Lock order (when multiple locks are acquired): `lifecycle_lock` -> `state`.
/// `encoder_slot` and `callback_state` are never held while dropping `MacEncoder`.
struct CameraHandle {
    lifecycle_lock: Mutex<()>,
    state: Mutex<CameraState>,
    callback_state: Arc<Mutex<CallbackState>>,
    encoder_slot: Mutex<Option<MacEncoder>>,
}

fn try_encode_latest(handle: &Arc<CameraHandle>) {
    // 1. Snapshot latest pixel buffer and request flags under `state` (briefly).
    let (pixel_buffer, frame_size, rate, next_id_hint) = {
        let Ok(mut state) = handle.state.lock() else {
            return;
        };
        if state.is_over || !state.is_asked || !state.is_new {
            return;
        }
        let Some(ref newest) = state.newest else {
            return;
        };
        // Check callback state without holding `encoder_slot`.
        if let Ok(cb) = handle.callback_state.lock()
            && cb.is_encoding
        {
            return;
        }
        let Some(retained) = CfOwned::retain(newest.as_ptr()) else {
            return;
        };
        // SAFETY: `retained` is a valid retained `CVPixelBufferRef`.
        let (w, h) = unsafe {
            (
                CVPixelBufferGetWidth(retained.as_ptr()) as i64,
                CVPixelBufferGetHeight(retained.as_ptr()) as i64,
            )
        };
        state.is_new = false;
        state.is_asked = false;
        state.next_encoder_id += 1;
        (
            retained,
            ScreenSize::new(w, h),
            state.rate,
            state.next_encoder_id,
        )
    };

    // 2. Replace/create encoder if needed, dropping any old encoder OUTSIDE all locks.
    let cb_failed = handle
        .callback_state
        .lock()
        .is_ok_and(|cb| cb.encoder_failed);
    let old_encoder = {
        let Ok(mut slot) = handle.encoder_slot.lock() else {
            return;
        };
        let need_replace = cb_failed || slot.as_ref().is_none_or(|enc| enc.size != frame_size);
        if need_replace { slot.take() } else { None }
    };
    drop(old_encoder);

    // 3. Ensure encoder exists and encode WITHOUT holding `state` or `callback_state`.
    let active_encoder_id;
    let encoded_ok = {
        let Ok(mut slot) = handle.encoder_slot.lock() else {
            return;
        };
        if slot.is_none() {
            let new_enc = MacEncoder::new(
                frame_size,
                rate,
                next_id_hint,
                handle.callback_state.clone(),
            );
            *slot = new_enc;
        }
        let Some(encoder) = slot.as_mut() else {
            if let Ok(mut cb) = handle.callback_state.lock() {
                cb.is_encoding = false;
                if let Some(waiter) = cb.waiter.take() {
                    let _ = waiter.send(None);
                }
            }
            return;
        };
        // Match callback state to the encoder that is about to encode.
        if let Ok(mut cb) = handle.callback_state.lock() {
            if cb.is_over {
                return;
            }
            cb.encoder_failed = false;
            cb.frame_size = encoder.size;
            cb.is_encoding = true;
            // Keep existing encoder_id if encoder was reused.
            if encoder.ctx_ptr.is_null() {
                return;
            }
            // SAFETY: `encoder.ctx_ptr` is owned by `encoder` and non-null while locked.
            cb.encoder_id = unsafe { (*encoder.ctx_ptr).encoder_id };
            active_encoder_id = cb.encoder_id;
        } else {
            return;
        }
        encoder.encode(pixel_buffer.as_ptr())
    };

    if !encoded_ok {
        let failed = handle.encoder_slot.lock().ok().and_then(|mut s| s.take());
        drop(failed);
        if let Ok(mut cb) = handle.callback_state.lock()
            && cb.encoder_id == active_encoder_id
        {
            cb.is_encoding = false;
            cb.encoder_failed = true;
            if let Some(waiter) = cb.waiter.take() {
                let _ = waiter.send(None);
            }
        }
    }
}

struct DelegateClass {
    cls: *const c_void,
    ivar_offset: isize,
}

// SAFETY: Objective-C class metadata and ivar offset are immutable after `objc_registerClassPair`.
unsafe impl Send for DelegateClass {}
// SAFETY: Immutable after initialization.
unsafe impl Sync for DelegateClass {}

static DELEGATE_CLASS: OnceLock<Option<DelegateClass>> = OnceLock::new();

fn delegate_class() -> Option<&'static DelegateClass> {
    DELEGATE_CLASS
        .get_or_init(|| {
            // SAFETY: Register a private Objective-C subclass of `NSObject` conforming to
            // `SCStreamOutput` and `SCStreamDelegate` exactly once.
            unsafe {
                let super_cls = objc_getClass(c"NSObject".as_ptr());
                if super_cls.is_null() {
                    return None;
                }
                let cls =
                    objc_allocateClassPair(super_cls, c"AereScreenStreamDelegate".as_ptr(), 0);
                if cls.is_null() {
                    return None;
                }
                let ptr_size = std::mem::size_of::<*mut c_void>();
                let ptr_align = std::mem::align_of::<*mut c_void>().trailing_zeros() as u8;
                if class_addIvar(
                    cls,
                    c"_aereCtx".as_ptr(),
                    ptr_size,
                    ptr_align,
                    c"^v".as_ptr(),
                ) == 0
                {
                    return None;
                }
                for proto_name in [c"SCStreamOutput", c"SCStreamDelegate"] {
                    let proto = objc_getProtocol(proto_name.as_ptr());
                    if !proto.is_null() {
                        let _ = class_addProtocol(cls, proto);
                    }
                }
                let _ = class_addMethod(
                    cls,
                    sel_registerName(c"stream:didOutputSampleBuffer:ofType:".as_ptr()),
                    sc_did_output_sample as *const () as *const c_void,
                    c"v@:@^{opaqueCMSampleBuffer=}q".as_ptr(),
                );
                let _ = class_addMethod(
                    cls,
                    sel_registerName(c"stream:didStopWithError:".as_ptr()),
                    sc_did_stop as *const () as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                let _ = class_addMethod(
                    cls,
                    sel_registerName(c"dealloc".as_ptr()),
                    sc_delegate_dealloc as *const () as *const c_void,
                    c"v@:".as_ptr(),
                );
                objc_registerClassPair(cls);
                let ivar = class_getInstanceVariable(cls, c"_aereCtx".as_ptr());
                if ivar.is_null() {
                    return None;
                }
                Some(DelegateClass {
                    cls,
                    ivar_offset: ivar_getOffset(ivar),
                })
            }
        })
        .as_ref()
}

fn delegate_ctx_slot(this: *mut c_void) -> Option<*mut *mut c_void> {
    let meta = delegate_class()?;
    // SAFETY: `this` is an instance of `AereScreenStreamDelegate` and `meta.ivar_offset` is its `_aereCtx` ivar offset.
    unsafe {
        Some(
            this.cast::<u8>()
                .offset(meta.ivar_offset)
                .cast::<*mut c_void>(),
        )
    }
}

extern "C" fn sc_did_output_sample(
    this: *mut c_void,
    _cmd: *mut c_void,
    _stream: *mut c_void,
    sample: *mut c_void,
    output_type: isize,
) {
    if output_type != K_SC_STREAM_OUTPUT_TYPE_SCREEN || sample.is_null() {
        return;
    }
    // SAFETY: `sample` is non-null; validate and verify `SCFrameStatusComplete`.
    unsafe {
        if CMSampleBufferIsValid(sample) == 0 {
            return;
        }
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 0);
        if attachments.is_null() || CFArrayGetCount(attachments) == 0 {
            return;
        }
        let first = CFArrayGetValueAtIndex(attachments, 0);
        if first.is_null() {
            return;
        }
        let status_val = CFDictionaryGetValue(first, SCStreamFrameInfoStatus);
        if cf_number_i64(status_val) != Some(K_SC_FRAME_STATUS_COMPLETE) {
            return;
        }
    }
    let Some(slot) = delegate_ctx_slot(this) else {
        return;
    };
    // SAFETY: `slot` holds a live `Arc::into_raw` pointer until `dealloc`.
    let raw_handle = unsafe { *slot }.cast::<CameraHandle>();
    if raw_handle.is_null() {
        return;
    }
    // SAFETY: Clone an `Arc` safely without consuming the ivar's ownership.
    let handle = unsafe {
        Arc::increment_strong_count(raw_handle);
        Arc::from_raw(raw_handle)
    };
    // SAFETY: `sample` is a valid video sample buffer with an image buffer when status is complete.
    let buffer = unsafe { CMSampleBufferGetImageBuffer(sample) };
    let Some(retained) = CfOwned::retain(buffer) else {
        return;
    };
    {
        let Ok(mut state) = handle.state.lock() else {
            return;
        };
        if state.is_over {
            return;
        }
        state.newest = Some(retained);
        state.is_new = true;
    }
    try_encode_latest(&handle);
}

extern "C" fn sc_did_stop(
    this: *mut c_void,
    _cmd: *mut c_void,
    _stream: *mut c_void,
    error: *mut c_void,
) {
    let Some(slot) = delegate_ctx_slot(this) else {
        return;
    };
    // SAFETY: `slot` holds a live `Arc::into_raw` pointer until `dealloc`.
    let raw_handle = unsafe { *slot }.cast::<CameraHandle>();
    if raw_handle.is_null() {
        return;
    }
    let is_stopped = if error.is_null() {
        false
    } else {
        // SAFETY: `error` is a valid `NSError` instance; `code` returns `NSInteger`.
        unsafe {
            let sel = sel_registerName(c"code".as_ptr());
            let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
                std::mem::transmute(objc_msgSend as *const ());
            f(error, sel) == K_SC_STREAM_ERROR_USER_STOPPED
        }
    };
    // SAFETY: Borrow the stored `Arc` safely without dropping it.
    let handle = unsafe { &*raw_handle };
    if let Ok(mut guard) = handle.state.lock()
        && !guard.is_over
    {
        guard.phase = StreamPhase::Stopping;
        guard.signal_stopped(is_stopped);
    }
}

extern "C" fn sc_delegate_dealloc(this: *mut c_void, _cmd: *mut c_void) {
    if let Some(slot) = delegate_ctx_slot(this) {
        // SAFETY: Take ownership of the stored `Arc` exactly once during `dealloc`.
        unsafe {
            let raw = (*slot).cast::<CameraHandle>();
            *slot = null_mut();
            if !raw.is_null() {
                drop(Arc::from_raw(raw));
            }
        }
    }
    // SAFETY: Invoke `[super dealloc]` on `NSObject`.
    unsafe {
        let super_cls = objc_getClass(c"NSObject".as_ptr());
        let mut sup = ObjcSuper {
            receiver: this,
            super_class: super_cls,
        };
        let f: unsafe extern "C" fn(*mut ObjcSuper, *mut c_void) =
            std::mem::transmute(objc_msgSendSuper as *const ());
        f(&raw mut sup, sel_registerName(c"dealloc".as_ptr()));
    }
}

fn make_sc_configuration(size: ScreenSize) -> Option<ObjOwned> {
    // SAFETY: Alloc/init `SCStreamConfiguration` and assign documented properties.
    unsafe {
        let cls = objc_getClass(c"SCStreamConfiguration".as_ptr());
        if cls.is_null() {
            return None;
        }
        let alloc: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let raw = alloc(cls, sel_registerName(c"alloc".as_ptr()));
        let cfg = ObjOwned::from_owned(alloc(raw, sel_registerName(c"init".as_ptr())))?;
        let set_usize: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
            std::mem::transmute(objc_msgSend as *const ());
        let set_isize: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) =
            std::mem::transmute(objc_msgSend as *const ());
        let set_u32: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(objc_msgSend as *const ());
        let set_u8: unsafe extern "C" fn(*mut c_void, *mut c_void, u8) =
            std::mem::transmute(objc_msgSend as *const ());
        let set_ptr: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
            std::mem::transmute(objc_msgSend as *const ());
        let set_time: unsafe extern "C" fn(*mut c_void, *mut c_void, CMTime) =
            std::mem::transmute(objc_msgSend as *const ());

        set_usize(
            cfg.as_ptr(),
            sel_registerName(c"setWidth:".as_ptr()),
            size.width.max(2) as usize,
        );
        set_usize(
            cfg.as_ptr(),
            sel_registerName(c"setHeight:".as_ptr()),
            size.height.max(2) as usize,
        );
        set_time(
            cfg.as_ptr(),
            sel_registerName(c"setMinimumFrameInterval:".as_ptr()),
            CMTime {
                value: 1,
                timescale: ScreenPace::MOST as i32,
                flags: K_CM_TIME_FLAGS_VALID,
                epoch: 0,
            },
        );
        set_isize(
            cfg.as_ptr(),
            sel_registerName(c"setQueueDepth:".as_ptr()),
            5,
        );
        set_u32(
            cfg.as_ptr(),
            sel_registerName(c"setPixelFormat:".as_ptr()),
            K_CV_PIXEL_FORMAT_420_BIPLANAR_VIDEO,
        );
        set_ptr(
            cfg.as_ptr(),
            sel_registerName(c"setColorMatrix:".as_ptr()),
            kCVImageBufferYCbCrMatrix_ITU_R_709_2,
        );
        set_ptr(
            cfg.as_ptr(),
            sel_registerName(c"setColorSpaceName:".as_ptr()),
            kCGColorSpaceSRGB,
        );
        set_u8(
            cfg.as_ptr(),
            sel_registerName(c"setShowsCursor:".as_ptr()),
            1,
        );
        set_u8(
            cfg.as_ptr(),
            sel_registerName(c"setCapturesAudio:".as_ptr()),
            0,
        );
        Some(cfg)
    }
}

extern "C" fn on_error_noop(_block: *mut c_void, _error: *mut c_void) {}

extern "C" fn on_start_capture(block: *mut ArcBlock<CameraHandle>, error: *mut c_void) {
    // SAFETY: `block` is a valid copied `ArcBlock<CameraHandle>`.
    let raw = unsafe { (*block).ctx };
    if raw.is_null() {
        return;
    }
    // SAFETY: Borrow `CameraHandle` for the duration of the callback.
    let handle = unsafe { &*raw };
    if let Ok(mut guard) = handle.state.lock() {
        if !error.is_null() {
            guard.phase = StreamPhase::Stopping;
            guard.signal_stopped(false);
        } else if !guard.is_over && guard.phase == StreamPhase::Ready {
            guard.phase = StreamPhase::Running;
        }
    }
}

extern "C" fn on_shareable_content(
    block: *mut ArcBlock<CameraHandle>,
    content: *mut c_void,
    error: *mut c_void,
) {
    // SAFETY: `block` is a valid copied `ArcBlock<CameraHandle>`.
    let raw = unsafe { (*block).ctx };
    if raw.is_null() {
        return;
    }
    // SAFETY: Increment strong count to obtain a safe owned `Arc`.
    let handle = unsafe {
        Arc::increment_strong_count(raw);
        Arc::from_raw(raw)
    };
    if !error.is_null() || content.is_null() {
        if let Ok(mut guard) = handle.state.lock() {
            guard.phase = StreamPhase::Stopping;
            guard.signal_stopped(false);
        }
        return;
    }
    let (display_id, size) = {
        let Ok(guard) = handle.state.lock() else {
            return;
        };
        if guard.is_over || guard.phase != StreamPhase::Starting {
            return;
        }
        (guard.display_id, guard.size)
    };
    // SAFETY: Build `SCContentFilter` + `SCStreamConfiguration` + `SCStream`, attach delegate,
    // and start capture while holding `lifecycle_lock` and an independently retained `ObjOwned`.
    unsafe {
        let msg_obj: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let displays = msg_obj(content, sel_registerName(c"displays".as_ptr()));
        if displays.is_null() {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        }
        let count = CFArrayGetCount(displays);
        let msg_u32: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
            std::mem::transmute(objc_msgSend as *const ());
        let display_id_sel = sel_registerName(c"displayID".as_ptr());
        let mut sc_display: *mut c_void = null_mut();
        for i in 0..count {
            let candidate = CFArrayGetValueAtIndex(displays, i).cast_mut();
            if !candidate.is_null() && msg_u32(candidate, display_id_sel) == display_id {
                sc_display = candidate;
                break;
            }
        }
        if sc_display.is_null() {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        }
        let arr_cls = objc_getClass(c"NSArray".as_ptr());
        let empty_windows = msg_obj(arr_cls, sel_registerName(c"array".as_ptr()));
        let filter_cls = objc_getClass(c"SCContentFilter".as_ptr());
        let filter_raw = msg_obj(filter_cls, sel_registerName(c"alloc".as_ptr()));
        let init_filter: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let Some(filter) = ObjOwned::from_owned(init_filter(
            filter_raw,
            sel_registerName(c"initWithDisplay:excludingWindows:".as_ptr()),
            sc_display,
            empty_windows,
        )) else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        let Some(cfg) = make_sc_configuration(size) else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        let Some(delegate_meta) = delegate_class() else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        let delegate_raw = msg_obj(
            delegate_meta.cls.cast_mut(),
            sel_registerName(c"alloc".as_ptr()),
        );
        let Some(delegate) =
            ObjOwned::from_owned(msg_obj(delegate_raw, sel_registerName(c"init".as_ptr())))
        else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        if let Some(slot) = delegate_ctx_slot(delegate.as_ptr()) {
            *slot = Arc::into_raw(handle.clone()).cast_mut().cast::<c_void>();
        }
        let stream_cls = objc_getClass(c"SCStream".as_ptr());
        let stream_raw = msg_obj(stream_cls, sel_registerName(c"alloc".as_ptr()));
        let init_stream: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let Some(stream) = ObjOwned::from_owned(init_stream(
            stream_raw,
            sel_registerName(c"initWithFilter:configuration:delegate:".as_ptr()),
            filter.as_ptr(),
            cfg.as_ptr(),
            delegate.as_ptr(),
        )) else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        let Some(queue) = DispatchQueue::serial(c"aere.screen.camera") else {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        };
        let mut add_err: *mut c_void = null_mut();
        let add_output: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            isize,
            *mut c_void,
            *mut *mut c_void,
        ) -> u8 = std::mem::transmute(objc_msgSend as *const ());
        let added = add_output(
            stream.as_ptr(),
            sel_registerName(c"addStreamOutput:type:sampleHandlerQueue:error:".as_ptr()),
            delegate.as_ptr(),
            K_SC_STREAM_OUTPUT_TYPE_SCREEN,
            queue.as_ptr(),
            &raw mut add_err,
        );
        if added == 0 {
            if let Ok(mut guard) = handle.state.lock() {
                guard.signal_stopped(false);
            }
            return;
        }
        // Serialize start vs stop and keep an independently retained `ObjOwned`
        // across `startCaptureWithCompletionHandler:` so `end()` cannot free the
        // stream or issue `stop` before `start` is submitted.
        let Ok(_lifecycle) = handle.lifecycle_lock.lock() else {
            return;
        };
        let Some(start_stream) = ObjOwned::retain(stream.as_ptr()) else {
            return;
        };
        let should_start = {
            let Ok(mut guard) = handle.state.lock() else {
                return;
            };
            if guard.is_over || guard.phase == StreamPhase::Stopping {
                false
            } else {
                guard.stream = Some(stream);
                guard.queue = Some(queue);
                guard.delegate = Some(delegate);
                guard.phase = StreamPhase::Ready;
                true
            }
        };
        if !should_start {
            return;
        }
        with_camera_block(
            handle.clone(),
            on_start_capture as *const () as *const c_void,
            |block_ptr| {
                let start_fn: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
                    std::mem::transmute(objc_msgSend as *const ());
                start_fn(
                    start_stream.as_ptr(),
                    sel_registerName(c"startCaptureWithCompletionHandler:".as_ptr()),
                    block_ptr,
                );
            },
        );
        drop(start_stream);
    }
}

struct MacCapture {
    handle: Arc<CameraHandle>,
    stopped_rx: watch::Receiver<Option<bool>>,
}

impl ScreenCapture for MacCapture {
    fn next_picture(&self) -> BoxFuture<'static, Option<Picture>> {
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut state) = self.handle.state.lock() else {
                return std::future::ready(None).boxed();
            };
            if state.is_over {
                return std::future::ready(None).boxed();
            }
            if let Ok(mut cb) = self.handle.callback_state.lock() {
                if cb.is_over {
                    return std::future::ready(None).boxed();
                }
                cb.waiter = Some(tx);
            }
            state.is_asked = true;
        }
        try_encode_latest(&self.handle);
        async move { rx.await.ok().flatten() }.boxed()
    }

    fn again(&self) {
        if let Ok(mut slot) = self.handle.encoder_slot.lock()
            && let Some(encoder) = slot.as_mut()
        {
            encoder.needs_whole = true;
        }
        {
            let Ok(mut state) = self.handle.state.lock() else {
                return;
            };
            if state.is_over {
                return;
            }
            if state.newest.is_some() {
                state.is_new = true;
            }
        }
        try_encode_latest(&self.handle);
    }

    fn fit(&self, _display: i64, size: ScreenSize) {
        let Ok(_lifecycle) = self.handle.lifecycle_lock.lock() else {
            return;
        };
        let stream_ref = {
            let Ok(mut state) = self.handle.state.lock() else {
                return;
            };
            if state.is_over || state.size == size {
                return;
            }
            state.size = size;
            if state.phase != StreamPhase::Running {
                return;
            }
            state
                .stream
                .as_ref()
                .and_then(|stream| ObjOwned::retain(stream.as_ptr()))
        };
        let Some(stream_ref) = stream_ref else {
            return;
        };
        let Some(cfg) = make_sc_configuration(size) else {
            return;
        };
        with_camera_block(
            self.handle.clone(),
            on_error_noop as *const () as *const c_void,
            |block_ptr| {
                // SAFETY: `stream_ref`, `cfg`, and `block_ptr` are valid non-null Objective-C objects.
                unsafe {
                    let f: unsafe extern "C" fn(
                        *mut c_void,
                        *mut c_void,
                        *mut c_void,
                        *const c_void,
                    ) = std::mem::transmute(objc_msgSend as *const ());
                    f(
                        stream_ref.as_ptr(),
                        sel_registerName(c"updateConfiguration:completionHandler:".as_ptr()),
                        cfg.as_ptr(),
                        block_ptr,
                    );
                }
            },
        );
    }

    fn carry(&self, rate: f64) {
        if let Ok(mut state) = self.handle.state.lock() {
            state.rate = rate;
        }
        if let Ok(slot) = self.handle.encoder_slot.lock()
            && let Some(encoder) = slot.as_ref()
        {
            encoder.set_rate(rate);
        }
    }

    fn stopped(&self) -> BoxFuture<'static, bool> {
        let mut rx = self.stopped_rx.clone();
        async move {
            match rx.wait_for(Option::is_some).await {
                Ok(val) => val.unwrap_or(false),
                Err(_) => false,
            }
        }
        .boxed()
    }

    fn end(&self) {
        // Hold `lifecycle_lock` across stop submission so a concurrent `on_shareable_content`
        // cannot submit `startCapture` after `stopCapture`.
        let stream_to_stop = {
            let Ok(_lifecycle) = self.handle.lifecycle_lock.lock() else {
                return;
            };
            let stream = {
                let Ok(mut state) = self.handle.state.lock() else {
                    return;
                };
                if state.is_over {
                    return;
                }
                state.is_over = true;
                state.phase = StreamPhase::Stopping;
                state.is_asked = false;
                state.newest = None;
                let stream = state.stream.take();
                state.delegate = None;
                state.queue = None;
                stream
            };
            if let Ok(mut cb) = self.handle.callback_state.lock() {
                cb.is_over = true;
                cb.is_encoding = false;
                if let Some(waiter) = cb.waiter.take() {
                    let _ = waiter.send(None);
                }
            }
            if let Some(ref stream) = stream {
                with_camera_block(
                    self.handle.clone(),
                    on_error_noop as *const () as *const c_void,
                    |block_ptr| {
                        // SAFETY: `stream` and `block_ptr` are valid non-null Objective-C objects.
                        unsafe {
                            let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
                                std::mem::transmute(objc_msgSend as *const ());
                            f(
                                stream.as_ptr(),
                                sel_registerName(c"stopCaptureWithCompletionHandler:".as_ptr()),
                                block_ptr,
                            );
                        }
                    },
                );
            }
            stream
        };
        drop(stream_to_stop);
        // Drain and invalidate VideoToolbox encoder OUTSIDE all locks.
        let encoder = self
            .handle
            .encoder_slot
            .lock()
            .ok()
            .and_then(|mut s| s.take());
        drop(encoder);
    }
}

impl Drop for MacCapture {
    fn drop(&mut self) {
        self.end();
    }
}

pub(super) fn start_capture(
    display: i64,
    size: ScreenSize,
    rate: f64,
) -> Option<Box<dyn ScreenCapture>> {
    let display_id = u32::try_from(display).ok()?;
    let (pixel_w, pixel_h) = display_pixel_size(display_id)?;
    let target_size = super::scale_capture_size(pixel_w, pixel_h, size);
    let (stopped_tx, stopped_rx) = watch::channel(None);
    let handle = Arc::new(CameraHandle {
        lifecycle_lock: Mutex::new(()),
        state: Mutex::new(CameraState {
            display_id,
            size: target_size,
            rate,
            phase: StreamPhase::Starting,
            is_over: false,
            is_new: false,
            is_asked: false,
            next_encoder_id: 0,
            newest: None,
            stream: None,
            queue: None,
            delegate: None,
            stopped_tx,
        }),
        callback_state: Arc::new(Mutex::new(CallbackState {
            encoder_id: 0,
            frame_size: target_size,
            is_over: false,
            is_encoding: false,
            encoder_failed: false,
            waiter: None,
        })),
        encoder_slot: Mutex::new(None),
    });
    // SAFETY: Invoke `+[SCShareableContent getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:]`.
    let cls = unsafe { objc_getClass(c"SCShareableContent".as_ptr()) };
    if cls.is_null() {
        return None;
    }
    with_camera_block(
        handle.clone(),
        on_shareable_content as *const () as *const c_void,
        |block_ptr| {
            // SAFETY: `cls` is the `SCShareableContent` class and `block_ptr` is a valid block.
            unsafe {
                let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u8, u8, *const c_void) =
                    std::mem::transmute(objc_msgSend as *const ());
                f(
                    cls,
                    sel_registerName(
                        c"getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:"
                            .as_ptr(),
                    ),
                    0,
                    0,
                    block_ptr,
                );
            }
        },
    );
    Some(Box::new(MacCapture { handle, stopped_rx }))
}
