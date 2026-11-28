import { copyFile, mkdir, rm, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const siteRoot = fileURLToPath(new URL('../', import.meta.url));
const repositoryRoot = path.resolve(siteRoot, '..');
const publicRoot = path.join(siteRoot, 'public');
const brandRoot = path.join(publicRoot, 'assets', 'brand');
const sourceBrand = path.join(repositoryRoot, 'docs', 'assets', 'brand');
const brandFiles = ['olorin-lockup.svg', 'olorin-lockup-inverse.svg', 'olorin-tile.svg'];

await mkdir(brandRoot, { recursive: true });
await Promise.all([
  ...brandFiles.map((file) => copyFile(path.join(sourceBrand, file), path.join(brandRoot, file))),
  ...['olorin-mark.svg', 'olorin-mark-inverse.svg'].map((file) => rm(path.join(brandRoot, file), { force: true })),
]);
await copyFile(path.join(repositoryRoot, 'llms.txt'), path.join(publicRoot, 'llms.txt'));
await Promise.all(
  ['install.sh', 'install.ps1'].map((file) =>
    copyFile(path.join(repositoryRoot, 'scripts', file), path.join(publicRoot, file)),
  ),
);
await writeFile(path.join(publicRoot, '.nojekyll'), '');
console.log(`Synced ${brandFiles.length} brand SVGs, llms.txt, install.sh, install.ps1, and .nojekyll.`);
