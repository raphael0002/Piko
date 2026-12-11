// Copies the icons each page uses from assets/icons.svg into the page itself, so they show
// even when a page is opened straight from disk (browsers block <use> of an external file
// there). Run after editing icons or pages:  node site/tools/inline-icons.js
const fs = require('fs');
const path = require('path');

const site = path.join(__dirname, '..');
const sprite = fs.readFileSync(path.join(site, 'assets/icons.svg'), 'utf8');
const symbols = new Map([...sprite.matchAll(/<symbol id="([^"]+)"[\s\S]*?<\/symbol>/g)].map((m) => [m[1], m[0]]));
const START = '<!-- icons:start -->';
const END = '<!-- icons:end -->';

for (const page of fs.readdirSync(site).filter((f) => f.endsWith('.html'))) {
  const file = path.join(site, page);
  let html = fs.readFileSync(file, 'utf8').replace(/assets\/icons\.svg#/g, '#');
  html = html.replace(new RegExp(`${START}[\\s\\S]*?${END}\\n?`), '');
  const used = [...new Set([...html.matchAll(/<use href="#([^"]+)"/g)].map((m) => m[1]))];
  const missing = used.filter((id) => !symbols.has(id));
  if (missing.length) throw new Error(`${page}: no symbol for ${missing.join(', ')}`);
  // Not display:none: gradients inside a hidden <svg> stop painting in Chromium.
  const block = `${START}\n<svg xmlns="http://www.w3.org/2000/svg" aria-hidden="true" style="position:absolute;width:0;height:0;overflow:hidden">\n${used.map((id) => symbols.get(id)).join('\n')}\n</svg>\n${END}\n`;
  html = html.replace(/<body>\n/, `<body>\n${block}`);
  fs.writeFileSync(file, html);
  console.log(`${page}: ${used.length} icons`);
}
