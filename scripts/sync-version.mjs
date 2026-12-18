import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const rootDir = path.resolve(process.cwd());
const checkOnly = process.argv.includes('--check');

const ROOT_PKG = 'package.json';
const RUST_WORKSPACE_TOML = 'rust/Cargo.toml';
const RUST_LOCK = 'rust/Cargo.lock';
const ANDROID_VERSION_PROPS = 'android/version.properties';
const SYNC_TARGETS = [
  'packages/shared/package.json',
  'apps/signaling/package.json',
  'apps/web/package.json',
];
const SALINHA_PACKAGE_PREFIX = 'salinha-';
const CARGO_UPDATE_TIMEOUT_MS = 120_000;

function readJson(relPath) {
  return JSON.parse(fs.readFileSync(path.join(rootDir, relPath), 'utf8'));
}

function writeJson(relPath, data) {
  fs.writeFileSync(path.join(rootDir, relPath), `${JSON.stringify(data, null, 2)}\n`, 'utf8');
}

function readSalinhaLockEntries(lockText) {
  const entries = [];
  for (const block of lockText.split('[[package]]').slice(1)) {
    const nameMatch = /^\s*name = "([^"]+)"/m.exec(block);
    const versionMatch = /^\s*version = "([^"]+)"/m.exec(block);
    if (!nameMatch || !versionMatch) continue;
    if (!nameMatch[1].startsWith(SALINHA_PACKAGE_PREFIX)) continue;
    entries.push({ name: nameMatch[1], version: versionMatch[1] });
  }
  return entries;
}

function loadSalinhaLockEntries() {
  const lockPath = path.join(rootDir, RUST_LOCK);
  if (!fs.existsSync(lockPath)) {
    return { missing: true, entries: [] };
  }
  return {
    missing: false,
    entries: readSalinhaLockEntries(fs.readFileSync(lockPath, 'utf8')),
  };
}

function salinhaLockDiffers(version, loaded) {
  if (loaded.missing || loaded.entries.length === 0) return true;
  return loaded.entries.some((entry) => entry.version !== version);
}

function reportSalinhaLockMismatches(version) {
  const loaded = loadSalinhaLockEntries();
  if (loaded.missing) {
    console.error(
      `[sync-version] ${RUST_LOCK}: arquivo ausente; nenhum pacote salinha-* encontrado`,
    );
    process.exitCode = 1;
    return;
  }
  if (loaded.entries.length === 0) {
    console.error(`[sync-version] ${RUST_LOCK}: nenhum pacote salinha-* encontrado`);
    process.exitCode = 1;
    return;
  }
  for (const entry of loaded.entries) {
    if (entry.version === version) continue;
    console.error(
      `[sync-version] ${RUST_LOCK}: ${entry.name} version=${entry.version} != ${version} (${ROOT_PKG})`,
    );
    process.exitCode = 1;
  }
}

function describeCargoFailure(result) {
  if (result.error) {
    if (result.error.code === 'ENOENT') return 'cargo não encontrado no PATH';
    if (result.error.code === 'ETIMEDOUT') return 'cargo update excedeu 120s';
    return result.error.message;
  }
  const status = result.status ?? result.signal ?? 'desconhecido';
  return `cargo update --workspace --offline falhou (código ${status})`;
}

function cargoUpdateDetail(result) {
  const text = `${result.stderr || ''}\n${result.stdout || ''}`.trim();
  if (!text) return '';
  return text.split('\n').slice(-12).join('\n');
}

// O lock dos pacotes de workspace não acompanha o Cargo.toml sozinho. Sem cargo,
// ou se o update offline falhar, o sync segue: version:check é quem barra o CI.
function syncSalinhaCargoLock(version) {
  const before = loadSalinhaLockEntries();
  if (!salinhaLockDiffers(version, before)) return true;

  console.log(`[sync-version] ${RUST_LOCK}: executando cargo update --workspace --offline`);
  const result = spawnSync('cargo', ['update', '--workspace', '--offline'], {
    cwd: path.join(rootDir, 'rust'),
    encoding: 'utf8',
    timeout: CARGO_UPDATE_TIMEOUT_MS,
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  if (result.error || result.status !== 0) {
    console.log(
      `[sync-version] aviso: ${describeCargoFailure(result)}; ${RUST_LOCK} não foi atualizado. version:check falha no CI enquanto as versões salinha-* divergirem de ${ROOT_PKG}.`,
    );
    const detail = cargoUpdateDetail(result);
    if (detail) console.log(detail);
    return false;
  }

  const after = loadSalinhaLockEntries();
  if (salinhaLockDiffers(version, after)) {
    console.log(
      `[sync-version] aviso: cargo update concluiu, mas ${RUST_LOCK} ainda não reflete ${version} nos pacotes salinha-*. version:check falha no CI enquanto o lock divergir.`,
    );
    return false;
  }

  console.log(`[sync-version] ${RUST_LOCK}: version -> ${version}`);
  return true;
}

const rootPkg = readJson(ROOT_PKG);
const version = rootPkg.version;
if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) {
  console.error(`[sync-version] versão inválida em ${ROOT_PKG}: ${version}`);
  process.exit(1);
}

for (const relPath of SYNC_TARGETS) {
  const pkg = readJson(relPath);
  if (pkg.version === version) continue;
  if (checkOnly) {
    console.error(`[sync-version] ${relPath}: version=${pkg.version} != ${version} (${ROOT_PKG})`);
    process.exitCode = 1;
  } else {
    pkg.version = version;
    writeJson(relPath, pkg);
    console.log(`[sync-version] ${relPath}: version -> ${version}`);
  }
}

let cargoLockSynced = true;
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
        `[sync-version] ${RUST_WORKSPACE_TOML}: version=${currentRustVersion} != ${version} (${ROOT_PKG})`,
      );
      process.exitCode = 1;
    } else {
      const updated = rustToml.replace(workspaceVersionRegex, `$1${version}$3`);
      fs.writeFileSync(rustTomlPath, updated, 'utf8');
      console.log(`[sync-version] ${RUST_WORKSPACE_TOML}: version -> ${version}`);
    }
  }
  if (!checkOnly) {
    cargoLockSynced = syncSalinhaCargoLock(version);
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

if (checkOnly) {
  reportSalinhaLockMismatches(version);
} else if (cargoLockSynced) {
  console.log(`[sync-version] todas as versões sincronizadas em ${version}`);
} else {
  console.log(
    `[sync-version] manifests atualizados em ${version}; ${RUST_LOCK} permanece desatualizado.`,
  );
}
