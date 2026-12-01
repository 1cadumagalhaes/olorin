import { readFile, readdir, stat } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const distRoot = path.join(repoRoot, 'site', 'dist');
const repoBlobPrefix = 'https://github.com/1cadumagalhaes/olorin/blob/main/';
const MAX_PAGE_TRANSFER = 61440;
// Payload, not text. HTML that documents the product is meant to grow with the
// docs and the release history, and a ceiling on the sum of it only ever gets
// raised or forces history to be deleted. What a visitor pays on every page is
// the fixed weight: script, stylesheet, image, font. That is what this caps.
// The per-page transfer ceiling above still bounds the text itself.
const MAX_PAYLOAD_WEIGHT = 40960;
const PAYLOAD_EXTENSIONS = ['.js', '.mjs', '.css', '.svg', '.woff', '.woff2', '.png', '.jpg', '.jpeg', '.webp', '.avif', '.ico', '.gif', '.ttf', '.otf', '.wasm'];

const pages = [
  'index.html',
  'docs/index.html',
  'changelog/index.html',
  'pt-br/index.html',
  'pt-br/docs/index.html',
  'pt-br/changelog/index.html',
];
const landingPages = new Set(['index.html', 'pt-br/index.html']);
const staticOnlyPages = new Set([
  'docs/index.html',
  'pt-br/docs/index.html',
  'changelog/index.html',
  'pt-br/changelog/index.html',
]);

const errors = [];
const fail = (msg) => errors.push(msg);

async function exists(filePath) {
  try {
    const info = await stat(filePath);
    return info.isFile();
  } catch {
    return false;
  }
}

async function walkFiles(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await walkFiles(full)));
    else if (entry.isFile()) out.push(full);
  }
  return out;
}

function parseChangelogHeaders(raw, label) {
  const sections = raw.split(/\n(?=##\s+)/).filter((s) => s.startsWith('## '));
  if (sections.length === 0) fail(`${label}: no release headings found`);
  return sections.map((sec) => {
    const first = sec.split('\n', 1)[0];
    const m = first.match(/^##\s+(v[^\s]+)\s+\((\d{4}-\d{2}-\d{2})\)$/);
    if (!m) {
      fail(`${label}: malformed release heading "${first}"`);
      return { version: first, date: '', schema: '' };
    }
    const schemaLine = sec
      .split('\n')
      .map((l) => l.trim())
      .find((l) => l.startsWith('Schema:'));
    if (!schemaLine) fail(`${label}: missing Schema line under ${m[1]}`);
    return { version: m[1], date: m[2], schema: schemaLine || '' };
  });
}

function resolveDistTarget(htmlRel, rawRef) {
  const clean = rawRef.split('#')[0].split('?')[0].trim();
  if (!clean) return null;
  const fromDir = path.dirname(path.join(distRoot, htmlRel));
  let target = path.resolve(fromDir, clean);
  if (clean.endsWith('/') || !path.basename(target).includes('.')) {
    if (!clean.endsWith('/') && path.extname(target) === '' && path.basename(target) !== '.nojekyll') {
      target = path.join(target, 'index.html');
    } else if (clean.endsWith('/')) {
      target = path.join(target, 'index.html');
    }
  }
  return target;
}

function extractTags(html) {
  const withoutPre = html
    .replace(/<pre\b[^>]*>[\s\S]*?<\/pre>/gi, '')
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, (m) => {
      const open = m.match(/^<script\b[^>]*>/i);
      return open ? open[0] : '';
    })
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, '');
  return [...withoutPre.matchAll(/<([a-z][a-z0-9-]*)\b([^>]*)>/gi)];
}

function readAttr(attrs, name) {
  const re = new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i');
  const m = attrs.match(re);
  return m ? (m[1] ?? m[2] ?? m[3] ?? '') : null;
}

function visibleProse(html) {
  return html
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<svg\b[^>]*>[\s\S]*?<\/svg>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&mdash;|&#8212;|&#x2014;/gi, '\u2014')
    .replace(/&ndash;|&#8211;|&#x2013;/gi, '\u2013')
    .replace(/&middot;|&#183;|&#x00b7;/gi, '\u00b7');
}

// 1. Required build artifacts and llms.txt byte identity
const allDistFiles = (await walkFiles(distRoot)).sort();
for (const file of allDistFiles) {
  const rel = path.relative(distRoot, file).split(path.sep).join('/');
  if (rel.startsWith('_astro/') && rel.endsWith('.js')) {
    fail(`forbidden _astro JS bundle present: ${rel}`);
  }
}

for (const reqFile of [...pages, 'llms.txt', '.nojekyll', 'install.sh', 'install.ps1']) {
  if (!(await exists(path.join(distRoot, reqFile)))) {
    fail(`missing required dist file: ${reqFile}`);
  }
}

if ((await exists(path.join(distRoot, 'llms.txt'))) && (await exists(path.join(repoRoot, 'llms.txt')))) {
  const [distLlms, rootLlms] = await Promise.all([
    readFile(path.join(distRoot, 'llms.txt')),
    readFile(path.join(repoRoot, 'llms.txt')),
  ]);
  if (!distLlms.equals(rootLlms)) {
    fail('site/dist/llms.txt is not byte-identical to repository llms.txt');
  }
  const llmsText = distLlms.toString('utf8');
  if (/[^\x09\x0A\x0D\x20-\x7E]/.test(llmsText)) {
    fail('site/dist/llms.txt contains non-ASCII characters (risks UTF-8 mojibake without charset header)');
  }
}

// 1b. Install scripts ship byte-identical to the repository copies and stay ASCII
for (const [name, forbidden, label] of [
  ['install.sh', /[^\x09\x0A\x20-\x7E]/, 'CR or non-ASCII'],
  ['install.ps1', /[^\x09\x0A\x0D\x20-\x7E]/, 'non-ASCII'],
]) {
  const distScript = path.join(distRoot, name);
  const repoScript = path.join(repoRoot, 'scripts', name);
  if (!(await exists(distScript)) || !(await exists(repoScript))) continue;
  const [distBytes, repoBytes] = await Promise.all([readFile(distScript), readFile(repoScript)]);
  if (!distBytes.equals(repoBytes)) {
    fail(`site/dist/${name} is not byte-identical to scripts/${name}`);
  }
  if (forbidden.test(distBytes.toString('latin1'))) {
    fail(`site/dist/${name} contains ${label} bytes`);
  }
}

// 2. Changelog header parity
const [enChangelogRaw, ptChangelogRaw] = await Promise.all([
  readFile(path.join(repoRoot, 'CHANGELOG.md'), 'utf8'),
  readFile(path.join(repoRoot, 'site', 'src', 'content', 'changelog.pt-br.md'), 'utf8'),
]);
const enReleases = parseChangelogHeaders(enChangelogRaw, 'CHANGELOG.md');
const ptReleases = parseChangelogHeaders(ptChangelogRaw, 'site/src/content/changelog.pt-br.md');
if (enReleases.length !== ptReleases.length) {
  fail(`changelog release count mismatch: EN=${enReleases.length}, PT-BR=${ptReleases.length}`);
} else {
  for (let i = 0; i < enReleases.length; i++) {
    const a = enReleases[i];
    const b = ptReleases[i];
    if (a.version !== b.version || a.date !== b.date || a.schema !== b.schema) {
      fail(`changelog parity mismatch at index ${i}: ${JSON.stringify(a)} vs ${JSON.stringify(b)}`);
    }
  }
}

// 3. Per-page HTML, link, asset, no-JS, unslop, footer, and transfer checks
const transfers = [];
for (const page of pages) {
  const fullPath = path.join(distRoot, page);
  if (!(await exists(fullPath))) continue;
  const html = await readFile(fullPath, 'utf8');
  const htmlBytes = Buffer.byteLength(html);
  const pageAssets = new Set();

  if (staticOnlyPages.has(page) && /<script\b/i.test(html)) {
    fail(`${page}: unexpected <script> tag in script-free route`);
  }

  if (page.endsWith('changelog/index.html')) {
    if (!html.includes('<code>')) {
      fail(`${page}: expected rendered <code> elements in changelog`);
    }
    if (visibleProse(html).includes('`')) {
      fail(`${page}: raw markdown backticks left in changelog prose`);
    }
  }

  if (landingPages.has(page)) {
    for (const marker of [
      'class="graph-fallback"',
      '<svg',
      'data-ledger-inspector',
      'data-pane="facts"',
      'data-pane="transitions"',
      'data-pane="json"',
      'data-mode-block="valid"',
      'data-mode-block="fenced"',
      'hero-graph.js',
      'ledger-inspector.js',
    ]) {
      if (!html.includes(marker)) fail(`${page}: missing landing marker ${marker}`);
    }
    for (const js of ['hero-graph.js', 'ledger-inspector.js']) {
      if (!(await exists(path.join(distRoot, js)))) fail(`missing landing script in dist: ${js}`);
    }
  }

  for (const [rawTag, tagName, attrs] of extractTags(html)) {
    if (/\son[a-z]+\s*=/i.test(attrs)) {
      fail(`${page}: inline event handler found in tag ${rawTag.slice(0, 80)}`);
    }

    const candidates = [];
    const href = readAttr(attrs, 'href');
    const src = readAttr(attrs, 'src');
    const srcset = readAttr(attrs, 'srcset');
    const rel = (readAttr(attrs, 'rel') || '').toLowerCase();

    if (href !== null) candidates.push({ attr: 'href', val: href, isAsset: tagName === 'link' && (rel.includes('stylesheet') || rel.includes('icon')) });
    if (src !== null) candidates.push({ attr: 'src', val: src, isAsset: tagName === 'script' || tagName === 'img' });
    if (srcset !== null) {
      for (const part of srcset.split(',')) {
        const urlPart = part.trim().split(/\s+/)[0];
        if (urlPart) candidates.push({ attr: 'srcset', val: urlPart, isAsset: tagName === 'source' });
      }
    }

    for (const { attr, val, isAsset } of candidates) {
      if (!val || val.startsWith('#') || val.startsWith('mailto:') || val.startsWith('data:')) continue;
      if (val.startsWith('http://') || val.startsWith('https://')) {
        if (val.startsWith(repoBlobPrefix)) {
          const relRepo = val.slice(repoBlobPrefix.length).split('#')[0];
          const repoTarget = path.resolve(repoRoot, relRepo);
          if (!repoTarget.startsWith(repoRoot) || !(await exists(repoTarget))) {
            fail(`${page}: broken GitHub blob link ${val}`);
          }
        }
        continue;
      }

      const resolved = resolveDistTarget(page, val);
      if (!resolved || (!resolved.startsWith(distRoot + path.sep) && resolved !== distRoot)) {
        fail(`${page}: ${attr} escapes dist directory: ${val}`);
        continue;
      }
      if (!(await exists(resolved))) {
        fail(`${page}: broken relative ${attr} "${val}" -> ${path.relative(repoRoot, resolved)}`);
        continue;
      }
      if ((tagName === 'img' || (tagName === 'source' && attr === 'srcset')) && val.endsWith('.svg')) {
        // SVG file existence inside dist already confirmed above.
      }
      if (isAsset) pageAssets.add(resolved);
    }
  }

  let assetBytes = 0;
  for (const assetPath of pageAssets) {
    assetBytes += (await stat(assetPath)).size;
  }
  const transfer = htmlBytes + assetBytes;
  transfers.push({ page, htmlBytes, assetBytes, transfer });
  if (transfer > MAX_PAGE_TRANSFER) {
    fail(`${page}: page transfer ${transfer} bytes exceeds ${MAX_PAGE_TRANSFER} byte limit`);
  }

  const prose = visibleProse(html);
  for (const [ch, name] of [
    ['\u2014', 'em dash'],
    ['\u2013', 'en dash'],
    ['\u00b7', 'middle dot'],
  ]) {
    if (prose.includes(ch)) fail(`${page}: forbidden ${name} found in visible HTML prose`);
  }
  if (/tengwar/i.test(prose)) {
    fail(`${page}: forbidden word "Tengwar" found in visible HTML prose`);
  }

  const footerMatch = html.match(/<footer\b[^>]*>([\s\S]*?)<\/footer>/i);
  if (!footerMatch) {
    fail(`${page}: missing <footer>`);
  } else {
    const footerText = visibleProse(footerMatch[1]).replace(/\s+/g, ' ').trim();
    if (!footerText.includes('Olorin 0.3.0, AGPL-3.0-or-later.')) {
      fail(`${page}: footer missing exact attribution ("Olorin 0.3.0, AGPL-3.0-or-later."), got "${footerText}"`);
    }
    if (/schema/i.test(footerText) || /tengwar/i.test(footerText)) {
      fail(`${page}: footer mentions forbidden word (schema or Tengwar): "${footerText}"`);
    }
  }
}

// 4. Payload weight: everything the browser must fetch and parse on every page,
// independent of how much text the site carries.
let payloadBytes = 0;
for (const file of allDistFiles) {
  if (!PAYLOAD_EXTENSIONS.includes(path.extname(file).toLowerCase())) continue;
  payloadBytes += (await stat(file)).size;
}
if (payloadBytes > MAX_PAYLOAD_WEIGHT) {
  fail(`site payload ${payloadBytes} bytes exceeds ${MAX_PAYLOAD_WEIGHT} byte budget (script, style, image, font)`);
}

for (const t of transfers) {
  console.log(`transfer ${t.page.padEnd(26)} ${String(t.transfer).padStart(6)} B (html ${t.htmlBytes} + assets ${t.assetBytes})`);
}
console.log(`payload ${payloadBytes} B / ${MAX_PAYLOAD_WEIGHT} B (${(payloadBytes / 1024).toFixed(2)} KiB) -- script, style, image, font`);

if (errors.length > 0) {
  console.error(`\ncheck-site failed (${errors.length} error(s)):`);
  for (const err of errors) console.error(`- ${err}`);
  process.exit(1);
}

console.log(`site-check: ok (${pages.length} routes, ${allDistFiles.length} dist files)`);
