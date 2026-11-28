import englishMarkdown from '../../../CHANGELOG.md?raw';
import portugueseMarkdown from '../content/changelog.pt-br.md?raw';

export interface ReleaseNotes {
  version: string;
  date: string;
  schema: string;
  changes: string[];
  upgradeNotes: string[];
}

export function parseChangelog(markdown: string, source = 'changelog'): ReleaseNotes[] {
  const headings = [...markdown.matchAll(/^## v/gm)];
  if (headings.length === 0) throw new Error(`${source}: no release sections found`);
  const sections = headings.map((heading, index) => markdown.slice(heading.index, headings[index + 1]?.index ?? markdown.length));

  return sections.map((section) => {
    const lines = section.trim().split(/\r?\n/);
    const heading = /^## (v\d+\.\d+\.\d+) \((\d{4}-\d{2}-\d{2})\)$/.exec(lines.shift() ?? '');
    if (!heading) throw new Error(`${source}: malformed release heading`);
    while (lines[0]?.trim() === '') lines.shift();
    const schemaLine = lines.shift()?.trim();
    const schemaMatch = /^Schema: (v\d+, envelope v\d+)$/.exec(schemaLine ?? '');
    if (!schemaMatch) throw new Error(`${source}: missing or malformed schema for ${heading[1]}`);

    let sectionName: 'changes' | 'upgradeNotes' | null = null;
    const changes: string[] = [];
    const upgradeNotes: string[] = [];
    for (const rawLine of lines) {
      const line = rawLine.trim();
      if (!line) continue;
      if (/^### (Changes|Behavior changes|Behavioral changes|Mudanças de comportamento)$/.test(line)) {
        sectionName = 'changes';
        continue;
      }
      if (/^### (Upgrade notes|Notas de atualização)$/.test(line)) {
        sectionName = 'upgradeNotes';
        continue;
      }
      if (!sectionName || !line.startsWith('- ')) throw new Error(`${source}: malformed list in ${heading[1]}`);
      (sectionName === 'changes' ? changes : upgradeNotes).push(line.slice(2).trim());
    }
    if (changes.length === 0 || upgradeNotes.length === 0) throw new Error(`${source}: incomplete release ${heading[1]}`);
    return { version: heading[1], date: heading[2], schema: schemaMatch[1], changes, upgradeNotes };
  });
}

export const changelog = parseChangelog(englishMarkdown, 'CHANGELOG.md');
export const changelogPtBr = parseChangelog(portugueseMarkdown, 'changelog.pt-br.md');
if (
  changelog.length !== changelogPtBr.length ||
  changelog.some((release, index) => {
    const translated = changelogPtBr[index];
    return release.version !== translated.version || release.date !== translated.date || release.schema !== translated.schema;
  })
) {
  throw new Error('English and Portuguese changelog release metadata differ');
}
