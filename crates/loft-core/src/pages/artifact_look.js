// Added for Aere Agents.
// What is plainly wrong on a page, in words for the agent that made it: pictures that didn't come, a page wider than it should be, words that
// are cut off, too pale or too small. The same as the Mac app's (ArtifactDrawing.swift).
(() => {
  const said = [], say = (text) => { if (said.length < 20 && !said.includes(text)) said.push(text); };
  const name = (el) => {
    const words = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('alt') || '').trim().replace(/\s+/g, ' ').slice(0, 40);
    return `<${el.localName}${el.id ? '#' + el.id : ''}>` + (words ? ` "${words}"` : '');
  };
  const wide = document.documentElement.clientWidth;
  if (document.documentElement.scrollWidth > wide + 1) say(`The page is ${document.documentElement.scrollWidth} px wide in a frame of ${wide} px: something sticks out at the right.`);
  for (const img of document.images) if (!img.complete || !img.naturalWidth) say(`This picture doesn't show: ${(img.getAttribute('src') || 'no address').slice(0, 80)}`);
  const rgb = (text) => { const n = (text.match(/[\d.]+/g) || []).map(Number); return text.startsWith('rgb') && n.length > 2 ? [n[0], n[1], n[2], n[3] ?? 1] : null; };
  const light = ([r, g, b]) => { const [x, y, z] = [r, g, b].map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * x + 0.7152 * y + 0.0722 * z; };
  const behind = (el) => {
    for (let at = el; at; at = at.parentElement) {
      const style = getComputedStyle(at), colour = rgb(style.backgroundColor);
      if (style.backgroundImage !== 'none') return null;
      if (colour && colour[3] > 0.99) return colour;
      if (colour && colour[3] > 0) return null;
    }
    return [255, 255, 255, 1];
  };
  let seen = 0;
  for (const el of document.body ? document.body.querySelectorAll('*') : []) {
    if (++seen > 4000) break;
    const own = [...el.childNodes].some((node) => node.nodeType === 3 && node.data.trim());
    if (!own) continue;
    const style = getComputedStyle(el), box = el.getBoundingClientRect();
    if (!box.width || !box.height || style.visibility === 'hidden' || +style.opacity < 0.1) continue;
    if (parseFloat(style.fontSize) < 9) say(`Very small words (${style.fontSize}): ${name(el)}`);
    if (style.overflowX !== 'visible' && style.textOverflow !== 'ellipsis' && !['auto', 'scroll'].includes(style.overflowX) && el.scrollWidth > el.clientWidth + 2) say(`Words are cut off: ${name(el)}`);
    const ink = rgb(style.color), paper = behind(el);
    if (ink && ink[3] > 0.99 && paper) {
      const [a, b] = [light(ink), light(paper)], contrast = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      if (contrast < 3) say(`Hard to read (contrast ${contrast.toFixed(1)}): ${name(el)}`);
    }
  }
  return said;
})()
