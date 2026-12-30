// Draws the Mermaid blocks (again when light or dark changes), and lets a picture be clicked to its real size.
(() => {
  const root = document.documentElement, scheme = matchMedia('(prefers-color-scheme: dark)');
  const value = (name) => getComputedStyle(root).getPropertyValue(name).trim();
  let round = 0;
  // (A heading that is called Mermaid has that name, too.)
  const isThere = () => typeof window.mermaid?.initialize === 'function';
  async function draw(report) {
    const blocks = [...document.querySelectorAll('.aere-mermaid')], mine = ++round;
    // (A doc's first diagram may come while it is open.)
    if (blocks.length && !isThere()) await new Promise((done) => { const el = document.createElement('script'); el.src = '/.aere-mermaid.js'; el.onload = el.onerror = done; document.head.append(el); });
    if (mine !== round) return;
    if (blocks.length && !isThere()) { root.dataset.aereReady = '1'; throw new Error("Mermaid didn't load"); }
    if (blocks.length) mermaid.initialize({
      startOnLoad: false, securityLevel: 'strict', suppressErrorRendering: true, theme: 'base', darkMode: scheme.matches,
      fontFamily: value('--aere-font'),
      themeVariables: { darkMode: scheme.matches, background: value('--aere-paper'), primaryColor: value('--aere-card'),
        primaryTextColor: value('--aere-ink'), primaryBorderColor: value('--aere-ink'), lineColor: value('--aere-ink-2'),
        secondaryColor: value('--aere-paper'), tertiaryColor: value('--aere-paper'), textColor: value('--aere-ink') } });
    for (const [index, block] of blocks.entries()) {
      const [drawing, problem, source] = ['.drawing', '.problem', '.source'].map((name) => block.querySelector(name));
      try {
        const { svg } = await mermaid.render(`aere-mermaid-${mine}-${index}`, source.textContent);
        if (mine !== round) return;
        drawing.innerHTML = svg; problem.hidden = source.hidden = true;
      } catch (error) {
        drawing.textContent = ''; problem.textContent = String(error?.message ?? error); problem.hidden = source.hidden = false;
        if (report) reportError(new Error('Mermaid: ' + problem.textContent));
      }
    }
    root.dataset.aereReady = '1';
  }
  scheme.addEventListener('change', () => draw(false));
  document.addEventListener('aere-draw', () => draw(true));
  document.querySelector('img.picture')?.addEventListener('click', (event) => event.target.classList.toggle('actual'));
  draw(true);
})();
