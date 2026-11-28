import { defineConfig } from 'astro/config';
import { realpathSync } from 'node:fs';
import { readdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const astroEntry = realpathSync(createRequire(import.meta.url).resolve('astro/package.json'));
const esbuild = createRequire(astroEntry)('esbuild');

async function walkHtml(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await walkHtml(full)));
    else if (entry.name.endsWith('.html')) out.push(full);
  }
  return out;
}

export default defineConfig({
  output: 'static',
  site: process.env.SITE_URL || 'https://1cadumagalhaes.github.io/olorin/',
  trailingSlash: 'always',
  build: { format: 'directory', inlineStylesheets: 'never' },
  vite: { server: { allowedHosts: ['.tail2f4647.ts.net'] } },
  integrations: [
    {
      name: 'minify-and-relativize',
      hooks: {
        'astro:build:done': async ({ dir }) => {
          const out = fileURLToPath(dir);
          const astroDir = path.join(out, '_astro');
          const cssFiles = (await readdir(astroDir)).filter((f) => f.endsWith('.css')).map((f) => path.join(astroDir, f));
          const jsFiles = ['hero-graph.js', 'ledger-inspector.js'].map((f) => path.join(out, f));
          const htmlFiles = await walkHtml(out);
          await Promise.all([
            ...jsFiles.map(async (target) => {
              const { code } = await esbuild.transform(await readFile(target, 'utf8'), { minify: true, target: 'es2022' });
              await writeFile(target, code);
            }),
            ...cssFiles.map(async (target) => {
              const { code } = await esbuild.transform(await readFile(target, 'utf8'), { loader: 'css', minify: true });
              await writeFile(target, code);
            }),
            ...htmlFiles.map(async (target) => {
              const relDir = path.relative(out, path.dirname(target));
              const prefix = relDir ? `${relDir.split(path.sep).map(() => '..').join('/')}/` : './';
              const src = await readFile(target, 'utf8');
              const fixed = src.replace(/(href|src)="\/_astro\/([^"]+)"/g, `$1="${prefix}_astro/$2"`);
              if (fixed !== src) await writeFile(target, fixed);
            }),
          ]);
        },
      },
    },
  ],
});
