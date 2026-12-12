import fs from 'node:fs';
import path from 'node:path';

const rootDir = path.resolve(process.cwd());
const checkOnly = process.argv.includes('--check');

const DESKTOP_PKG = 'apps/desktop/package.json';
const SYNC_TARGETS = [
  'package.json',
  'packages/shared/package.json',
  'apps/signaling/package.json',
];

function readJson(relPath) {
  return JSON.parse(fs.readFileSync(path.join(rootDir, relPath), 'utf8'));
}

function writeJson(relPath, data) {
  fs.writeFileSync(path.join(rootDir, relPath), `${JSON.stringify(data, null, 2)}\n`, 'utf8');
}

const desktop = readJson(DESKTOP_PKG);
const version = desktop.version;
if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) {
  console.error(`[sync-version] versão inválida em ${DESKTOP_PKG}: ${version}`);
  process.exit(1);
}

const electronRange = desktop.devDependencies?.electron ?? '';
const electronVersion = electronRange.replace(/^[\^~>=<\s]+/, '').split(/\s+/)[0];
if (desktop.build && electronVersion && desktop.build.electronVersion !== electronVersion) {
  if (checkOnly) {
    console.error(
      `[sync-version] ${DESKTOP_PKG}: build.electronVersion=${desktop.build.electronVersion} != electron=${electronVersion}`,
    );
    process.exitCode = 1;
  } else {
    desktop.build.electronVersion = electronVersion;
    writeJson(DESKTOP_PKG, desktop);
    console.log(`[sync-version] ${DESKTOP_PKG}: electronVersion -> ${electronVersion}`);
  }
}

for (const relPath of SYNC_TARGETS) {
  const pkg = readJson(relPath);
  if (pkg.version === version) continue;
  if (checkOnly) {
    console.error(
      `[sync-version] ${relPath}: version=${pkg.version} != ${version} (${DESKTOP_PKG})`,
    );
    process.exitCode = 1;
  } else {
    pkg.version = version;
    writeJson(relPath, pkg);
    console.log(`[sync-version] ${relPath}: version -> ${version}`);
  }
}

if (!checkOnly) {
  console.log(`[sync-version] todas as versões sincronizadas em ${version}`);
}
