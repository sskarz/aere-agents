//! Bounds on what a device sends. A phone or an emulator is a computer of
//! its own, and what it says (its screen's size, how long an answer is) is
//! kept only once it is known to be of a size a real one would send.

use std::io::{Error, Result};
use std::process::Output;
use tokio::io::{AsyncRead, AsyncReadExt as _};

/// The longest side of a screen, in pixels.
const MAX_SIDE: u32 = 16_384;
/// The most pixels of a screen: more than an 8K one.
const MAX_PIXELS: u32 = 40_000_000;
/// The same, for a command line.
pub const MAX_PIXELS_TEXT: &str = "40000000";
/// The most a command may print: a picture of the largest screen, four
/// bytes a pixel.
const MAX_OUTPUT: u64 = 4 * MAX_PIXELS as u64 + 1024;
/// The most it may complain.
const MAX_ERRORS: u64 = 1 << 20;
/// The longest line read as it comes.
const MAX_LINE: usize = 64 * 1024;
/// The longest name of a device, in letters.
const MAX_NAME: usize = 100;

/// `width` × `height`, if a screen can have that size.
pub fn size(width: u32, height: u32) -> Option<(u32, u32)> {
    let sides = 1..=MAX_SIDE;
    (sides.contains(&width) && sides.contains(&height) && width * height <= MAX_PIXELS)
        .then_some((width, height))
}

/// The pixel at the fraction `at` of a side of `side` pixels.
pub fn pixel(at: f32, side: u32) -> i32 {
    let last = i32::try_from(side.saturating_sub(1)).unwrap_or(i32::MAX);
    ((at * side as f32).round() as i32).clamp(0, last)
}

pub fn name(text: &str) -> String {
    text.chars().take(MAX_NAME).collect()
}

/// What `child` prints until it ends. One that prints too much is an error,
/// and is ended if it was made with `kill_on_drop`.
pub async fn output(mut child: tokio::process::Child) -> Result<Output> {
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (stdout, stderr) =
        tokio::try_join!(all_of(stdout, MAX_OUTPUT), all_of(stderr, MAX_ERRORS))?;
    let status = child.wait().await?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

async fn all_of(from: Option<impl AsyncRead + Unpin>, most: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(from) = from {
        from.take(most + 1).read_to_end(&mut bytes).await?;
    }
    if bytes.len() as u64 > most {
        return Err(Error::other("it printed too much"));
    }
    Ok(bytes)
}

/// The lines of `from` as they come. One that is too long is an error.
pub fn lines<R: AsyncRead>(from: R) -> tokio_util::codec::FramedRead<R, Lines> {
    tokio_util::codec::FramedRead::new(from, Lines::new_with_max_length(MAX_LINE))
}
pub use tokio_util::codec::LinesCodec as Lines;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_screens_size_is_one() {
        assert_eq!(MAX_PIXELS.to_string(), MAX_PIXELS_TEXT);
        for good in [(1080, 2400), (7680, 4320), (1, 1)] {
            assert_eq!(size(good.0, good.1), Some(good));
        }
        for bad in [
            (0, 5),
            (5, 0),
            (16_385, 1),
            (16_384, 16_384),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(size(bad.0, bad.1), None);
        }
    }

    #[test]
    fn a_pixel_is_on_the_screen() {
        assert_eq!(pixel(0.5, 1080), 540);
        assert_eq!(pixel(2.0, 1080), 1079);
        assert_eq!(pixel(-1.0, 1080), 0);
        assert_eq!(pixel(f32::NAN, 1080), 0);
        assert_eq!(pixel(1.0, 0), 0);
        assert_eq!(pixel(1.0, u32::MAX), i32::MAX);
    }

    #[tokio::test]
    async fn reads_no_more_than_the_most() {
        let endless = || Some(tokio::io::repeat(b'x'));
        assert!(all_of(endless(), 100_000).await.is_err());
        let hundred = || Some(tokio::io::repeat(b'x').take(100));
        assert_eq!(all_of(hundred(), 100).await.unwrap().len(), 100);
        assert!(all_of(hundred(), 99).await.is_err());
        assert!(
            all_of(None::<tokio::io::Empty>, 5)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn an_endless_line_is_an_error() {
        use futures::StreamExt as _;
        let mut read = lines(&b"r=1\r\nr=2\n"[..]);
        assert_eq!(read.next().await.unwrap().unwrap(), "r=1");
        assert_eq!(read.next().await.unwrap().unwrap(), "r=2");
        assert!(read.next().await.is_none());
        assert!(
            lines(tokio::io::repeat(b'x'))
                .next()
                .await
                .unwrap()
                .is_err()
        );
    }
}
