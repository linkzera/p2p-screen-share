import fs from 'node:fs';
import path from 'node:path';

const rootDir = path.resolve(process.cwd());
const checkOnly = process.argv.includes('--check');

const DESKTOP_PKG = 'apps/desktop/package.json';
const RUST_WORKSPACE_TOML = 'rust/Cargo.toml';
const ANDROID_VERSION_PROPS = 'android/version.properties';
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

const rustTomlPath = path.join(rootDir, RUST_WORKSPACE_TOML);
if (fs.existsSync(rustTomlPath)) {
  const rustToml = fs.readFileSync(rustTomlPath, 'utf8');
  const workspaceVersionRegex = /^(\[workspace\.package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m;
  const match = workspaceVersionRegex.exec(rustToml);
  if (!match) {
    console.error(
      `[sync-version] [workspace.package] version não encontrada em ${RUST_WORKSPACE_TOML}`,
    );
    process.exit(1);
  }
  const currentRustVersion = match[2];
  if (currentRustVersion !== version) {
    if (checkOnly) {
      console.error(
        `[sync-version] ${RUST_WORKSPACE_TOML}: version=${currentRustVersion} != ${version} (${DESKTOP_PKG})`,
      );
      process.exitCode = 1;
    } else {
      const updated = rustToml.replace(workspaceVersionRegex, `$1${version}$3`);
      fs.writeFileSync(rustTomlPath, updated, 'utf8');
      console.log(`[sync-version] ${RUST_WORKSPACE_TOML}: version -> ${version}`);
    }
  }
}

const androidVersionPath = path.join(rootDir, ANDROID_VERSION_PROPS);
if (fs.existsSync(androidVersionPath)) {
  const [major, minor, patch] = version.split('.').map(Number);
  const expectedCode = String(major * 10000 + minor * 100 + patch);
  const propsRaw = fs.readFileSync(androidVersionPath, 'utf8');
  const nameMatch = /^VERSION_NAME=(.+)$/m.exec(propsRaw);
  const codeMatch = /^VERSION_CODE=(.+)$/m.exec(propsRaw);
  const currentName = nameMatch?.[1]?.trim();
  const currentCode = codeMatch?.[1]?.trim();

  if (currentName !== version || currentCode !== expectedCode) {
    if (checkOnly) {
      console.error(
        `[sync-version] ${ANDROID_VERSION_PROPS}: ${currentName} (${currentCode}) != ${version} (${expectedCode})`,
      );
      process.exitCode = 1;
    } else {
      const updated = `VERSION_NAME=${version}\nVERSION_CODE=${expectedCode}\n`;
      fs.writeFileSync(androidVersionPath, updated, 'utf8');
      console.log(
        `[sync-version] ${ANDROID_VERSION_PROPS}: version -> ${version} (${expectedCode})`,
      );
    }
  }
}

if (!checkOnly) {
  console.log(`[sync-version] todas as versões sincronizadas em ${version}`);
}
