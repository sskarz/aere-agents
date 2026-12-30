# Designs (aere-artifacts)

A design is a canvas with frames side by side. Each frame is an HTML page of its own, and the person changes it by hand: words, colours, sizes, places.

- The canvas runs no scripts, so what a script would draw is missing there. Inline SVG shows.
- data-name="Price" on an element is its name for the person. A colour that is a CSS variable on :root is changed in one place.
- Links between frames: <a href="pay.html">, or data-goes-to="pay.html" on any element. Play follows them.
- One frame: create_artifact with content. Several: a folder with one .html per frame, and design.json if they shouldn't just stand in a row:
  {"frames": [{"name": "Cart", "file": "cart.html", "width": 390, "x": 0, "y": 0, "height": 844}, {"name": "Pay", "file": "pay.html", "width": 390, "x": 486, "y": 0}]}
  Without height a frame is as tall as its page.
- update_artifact with file replaces or adds one frame, edit_artifact with file changes a part of one. All you save in one turn is one version.
- read_artifact with picture: true and file shows a frame as it is drawn, and what is wrong on it.
- The person's own changes are versions "by you". A frame they changed can be replaced once you have read it again.
- Dials are controls for this one design that the person can turn, in design.json beside frames:
  "dials": [{"id": "accent", "name": "Accent", "kind": "color", "value": "#d9482b", "options": ["#d9482b", "#2f6fde"]}, {"id": "round", "name": "Corners", "kind": "range", "value": 12, "min": 0, "max": 32, "step": 2, "unit": "px"}, {"id": "badge", "name": "Show the badge", "kind": "switch", "value": true}, {"id": "tone", "name": "Tone", "kind": "choice", "value": "calm", "options": ["calm", "loud"]}]
  Colours and ranges come to every page as CSS variables (--accent, --round), over the page's own of that name; switches and choices as attributes: html[data-badge="on"], html[data-tone="calm"].
- list_artifacts says which design is the project's house style (its colours, letters and tone). The person picks it in a design's ··· menu.

## Slides

Slides are a design with a page for each slide, 1280 by 720. What doesn't fit is cut off.

- design.json holds their order and names: {"frames": [{"name": "Start", "file": "start.html"}, {"name": "Prices", "file": "prices.html"}]}. Without it they go by file name.
- The person presents them full screen; Aere turns them. In the PowerPoint file words in real elements stay words; words in an SVG, turned or in a gradient become part of the picture.
