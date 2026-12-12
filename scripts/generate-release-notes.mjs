import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

function parseArgs(argv) {
  let tag = process.env.GITHUB_REF_NAME || '';
  let out = 'release-notes.md';

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--tag' && i + 1 < argv.length) {
      tag = argv[++i];
    } else if (arg === '--out' && i + 1 < argv.length) {
      out = argv[++i];
    }
  }

  return { tag: tag.trim(), out };
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function extractChangelogSection(changelog, tag) {
  if (!tag) return '';
  const normalized = tag.startsWith('v') ? tag.slice(1) : tag;
  const candidates = [`v${normalized}`, normalized];

  for (const candidate of candidates) {
    const headerRegex = new RegExp(`^##[ \\t]+${escapeRegExp(candidate)}(?:[ \\t]+.*)?$`, 'm');
    const match = headerRegex.exec(changelog);
    if (!match) continue;

    const afterHeader = changelog.slice(match.index + match[0].length);
    const nextHeaderMatch = /\n##\s+/.exec(afterHeader);
    const body = nextHeaderMatch ? afterHeader.slice(0, nextHeaderMatch.index) : afterHeader;
    const trimmed = body.trim();
    if (trimmed) return trimmed;
  }

  return '';
}

function generateFromGitLog(tag) {
  try {
    const tagsRaw = execFileSync('git', ['tag', '--sort=-v:refname'], { encoding: 'utf8' });
    const tags = tagsRaw
      .split(/\r?\n/)
      .map((t) => t.trim())
      .filter(Boolean);

    const currentIdx = tags.indexOf(tag);
    const prevTag = currentIdx !== -1 && currentIdx + 1 < tags.length ? tags[currentIdx + 1] : '';
    const range = prevTag ? `${prevTag}..${tag || 'HEAD'}` : tag || 'HEAD';

    const logRaw = execFileSync('git', ['log', range, '--pretty=format:- %s (%h)'], {
      encoding: 'utf8',
    });

    const lines = logRaw
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l && !/^- chore\(desktop\): bump version to /i.test(l));

    if (lines.length > 0) {
      return `### Mudanças em ${tag || 'esta versão'}\n\n${lines.join('\n')}`;
    }
  } catch {
    // Fallback below if git history is unavailable
  }

  return `Atualização ${tag || 'do Salinha P2P'}.`;
}

const { tag, out } = parseArgs(process.argv.slice(2));
const changelogPath = path.resolve(process.cwd(), 'CHANGELOG.md');

let notes = '';
if (fs.existsSync(changelogPath)) {
  const changelog = fs.readFileSync(changelogPath, 'utf8');
  notes = extractChangelogSection(changelog, tag);
}

if (!notes) {
  notes = generateFromGitLog(tag);
}

fs.writeFileSync(path.resolve(process.cwd(), out), `${notes.trim()}\n`, 'utf8');
