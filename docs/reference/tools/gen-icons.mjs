// Renders the outlined icons of the old client's src/app/plugins/diddyIcons.tsx (Lndr2501/diddy)
// to assets/icons/diddy/<kebab-name>.svg, the folds icons that the old client uses without
// redrawing them to assets/icons/folds/<kebab-name>.svg, and writes the Rust list
// crates/diddy-ui/src/icons.rs.
// usage: node gen-icons.mjs <old-repo>/cinny/src/app/plugins/diddyIcons.tsx <diddy-repo>
// The old repo needs its npm packages installed (`npm ci` in cinny/): folds is rendered with React.
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
const [src, repo] = process.argv.slice(2);
const text = fs.readFileSync(src, 'utf8');
const a = text.indexOf('const SLASH');
const b = text.indexOf('let applied');
let code = text.slice(a, b)
  .replace(/export const DIDDY_ICONS[^=]*=/, 'const DIDDY_ICONS =')
  .replace(/\n};\n/, '\n};\n');
const pre = `
const line=(d)=>({k:'line',d}); const shape=(d)=>({k:'shape',d}); const solid=(d)=>({k:'solid',d});
const ring=(cx,cy,r)=>({k:'circle',cx,cy,r,fill:'filled'}); const dot=(cx,cy,r=1.5)=>({k:'circle',cx,cy,r,fill:'always'});
const outline=(cx,cy,r)=>({k:'circle',cx,cy,r}); const cut=(d)=>({k:'cut',d}); const cutShape=(d)=>({k:'cutShape',d}); const cutDot=(cx,cy,r=1.5)=>({k:'cutDot',cx,cy,r});
const icon=(parts,transform)=>({parts,transform}); const icon2=(o,f)=>({parts:o,filledParts:f});
`;
const defs = new Function(pre + code + '\nreturn DIDDY_ICONS;')();
// Drawn for Diddy after the old client, in the same style; diddyIcons.tsx does not have them.
Object.assign(defs, new Function(pre + `return {
  Dice: icon([
    shape('M4 7.5a3.5 3.5 0 0 1 3.5-3.5h9a3.5 3.5 0 0 1 3.5 3.5v9a3.5 3.5 0 0 1-3.5 3.5h-9A3.5 3.5 0 0 1 4 16.5z'),
    cutDot(8.5, 8.5), cutDot(15.5, 8.5), cutDot(12, 12), cutDot(8.5, 15.5), cutDot(15.5, 15.5),
  ]),
};`)());
const stroke = 'stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"';
const render = (parts) => parts.map((p) => {
  switch (p.k) {
    case 'circle': return p.fill === 'always' ? `<circle cx="${p.cx}" cy="${p.cy}" r="${p.r}" fill="currentColor"/>` : `<circle cx="${p.cx}" cy="${p.cy}" r="${p.r}" fill="none" ${stroke}/>`;
    case 'cutDot': return `<circle cx="${p.cx}" cy="${p.cy}" r="${p.r}" fill="currentColor"/>`;
    case 'solid': return `<path d="${p.d}" fill="currentColor" ${stroke}/>`;
    default: return `<path d="${p.d}" fill="none" ${stroke}/>`;
  }
}).join('');
const sw = 'stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"';
// Filled variant: white shapes in a mask, details punched out in black, painted in currentColor.
const renderMask = (parts) => parts.map((p) => {
  switch (p.k) {
    case 'circle': return `<circle cx="${p.cx}" cy="${p.cy}" r="${p.r}" fill="${p.fill ? 'white' : 'none'}" ${sw} stroke="white"/>`;
    case 'cutDot': return `<circle cx="${p.cx}" cy="${p.cy}" r="${p.r}" fill="black"/>`;
    case 'cut': return `<path d="${p.d}" fill="none" ${sw} stroke="black"/>`;
    case 'cutShape': return `<path d="${p.d}" fill="black" ${sw} stroke="black"/>`;
    case 'line': return `<path d="${p.d}" fill="none" ${sw} stroke="white"/>`;
    default: return `<path d="${p.d}" fill="white" ${sw} stroke="white"/>`;
  }
}).join('');
const kebab = (s) => s.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase();
const dir = path.join(repo, 'assets/icons/diddy');
fs.mkdirSync(dir, { recursive: true });
const diddyNames = Object.keys(defs);
for (const n of diddyNames) {
  const { parts, transform } = defs[n];
  const body = render(parts);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">${transform ? `<g transform="${transform}">${body}</g>` : body}</svg>\n`;
  fs.writeFileSync(path.join(dir, kebab(n) + '.svg'), svg);
  const mask = renderMask(defs[n].filledParts || parts);
  const filled = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><mask id="m" maskUnits="userSpaceOnUse" x="-2" y="-2" width="28" height="28"><rect x="-2" y="-2" width="28" height="28" fill="black"/><g${transform ? ` transform="${transform}"` : ''}>${mask}</g></mask><rect x="-2" y="-2" width="28" height="28" fill="currentColor" mask="url(#m)"/></svg>\n`;
  fs.writeFileSync(path.join(dir, kebab(n) + '-filled.svg'), filled);
}

// The folds icons the old client uses and diddyIcons.tsx does not redraw, as folds draws them
// (Apache-2.0, see packaging/licenses/bundled.md). Sun and ShieldUser are only named in strings.
const cinny = path.resolve(path.dirname(src), '../../..');
const require = createRequire(path.join(cinny, 'package.json'));
const React = require('react');
const { renderToStaticMarkup } = require('react-dom/server');
const { Icons } = await import(require.resolve('folds'));
const used = new Set(['Sun', 'ShieldUser']);
const scan = (d) => {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = path.join(d, e.name);
    if (e.isDirectory()) scan(p);
    else if (/\.tsx?$/.test(e.name)) for (const m of fs.readFileSync(p, 'utf8').matchAll(/\bIcons\.([A-Z]\w*)/g)) used.add(m[1]);
  }
};
scan(path.join(cinny, 'src'));
const foldsNames = [...used].filter((n) => !(n in defs) && n in Icons);
const foldsDir = path.join(repo, 'assets/icons/folds');
fs.rmSync(foldsDir, { recursive: true, force: true });
fs.mkdirSync(foldsDir, { recursive: true });
for (const n of foldsNames) {
  for (const v of ['', '-filled']) {
    const inner = renderToStaticMarkup(React.createElement(React.Fragment, null, Icons[n](v !== '')));
    fs.writeFileSync(path.join(foldsDir, kebab(n) + v + '.svg'), `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="currentColor">${inner}</svg>\n`);
  }
}

const set = Object.fromEntries([...diddyNames.map((n) => [n, 'diddy']), ...foldsNames.map((n) => [n, 'folds'])]);
const names = Object.keys(set).sort();
const file = (n, v) => `icons/${set[n]}/${kebab(n)}${v}.svg`;
const variants = names.map((n) => `    ${n},`).join('\n');
const paths = names.map((n) => `            Icon::${n} => "${file(n, '')}",`).join('\n');
const filledPaths = names.map((n) => `            Icon::${n} => "${file(n, '-filled')}",`).join('\n');
const files = names.flatMap((n) => ['', '-filled'].map((v) => `    (\n        "${file(n, v)}",\n        include_bytes!("../../../assets/${file(n, v)}"),\n    ),`)).join('\n');
const rs = `//! The old client's icon set, generated by \`docs/reference/tools/gen-icons.mjs\`
//! from Lndr2501/diddy: Diddy's own drawing (rounded 1.8 strokes on a 24 px
//! grid) from \`cinny/src/app/plugins/diddyIcons.tsx\` in \`icons/diddy\`, and
//! the folds icons the old client uses without redrawing them in
//! \`icons/folds\`. Same names as the old client's \`Icons.*\`. Outlined and
//! filled variants.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
${variants}
}

impl Icon {
    /// Asset path to hand to \`gpui::svg().path(..)\`.
    pub const fn path(self) -> &'static str {
        match self {
${paths}
        }
    }

    /// The filled variant, used for active states.
    pub const fn path_filled(self) -> &'static str {
        match self {
${filledPaths}
        }
    }
}

/// Every icon file, for the asset source.
pub(crate) const ICON_FILES: &[(&str, &[u8])] = &[
${files}
];
`;
fs.writeFileSync(path.join(repo, 'crates/diddy-ui/src/icons.rs'), rs);
console.log(names.length, 'icons,', foldsNames.length, 'from folds');
