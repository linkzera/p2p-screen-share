import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(__dirname, '..');
const sourcePath = path.join(desktopRoot, 'native', 'win-audio-capture', 'win_audio_capture.cpp');
const outDir = path.join(desktopRoot, 'bin', 'win');
const outExe = path.join(outDir, 'win-audio-capture.exe');

if (process.platform !== 'win32') {
  console.log(`[build-win-audio] Skipping Windows helper build on ${process.platform}.`);
  process.exit(0);
}

mkdirSync(outDir, { recursive: true });
const tempObjDir = path.join(os.tmpdir(), `win-audio-capture-${process.pid}`);
mkdirSync(tempObjDir, { recursive: true });

function hasClInPath() {
  const probe = spawnSync('where', ['cl.exe'], { stdio: 'ignore' });
  return probe.status === 0;
}

function findVcvars64() {
  const programFilesX86 = process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)';
  const vswhere = path.join(programFilesX86, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe');
  if (!existsSync(vswhere)) {
    return null;
  }

  try {
    const installPath = execFileSync(
      vswhere,
      [
        '-latest',
        '-products',
        '*',
        '-requires',
        'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
        '-property',
        'installationPath',
      ],
      { encoding: 'utf8' },
    ).trim();

    if (!installPath) return null;
    const vcvars = path.join(installPath, 'VC', 'Auxiliary', 'Build', 'vcvars64.bat');
    return existsSync(vcvars) ? vcvars : null;
  } catch {
    return null;
  }
}

try {
  const clArgs = [
    '/nologo',
    '/std:c++17',
    '/O2',
    '/EHsc',
    '/DUNICODE',
    '/D_UNICODE',
    `/Fo${tempObjDir}\\`,
    sourcePath,
    `/Fe:${outExe}`,
  ];

  let result;
  if (hasClInPath()) {
    result = spawnSync('cl.exe', clArgs, { stdio: 'inherit' });
  } else {
    const vcvars = findVcvars64();
    if (!vcvars) {
      console.error('[build-win-audio] MSVC compiler (cl.exe / vcvars64.bat) not found.');
      process.exit(1);
    }
    const quotedCl = ['cl.exe', ...clArgs].map((arg) => `"${arg}"`).join(' ');
    const cmdLine = `"${vcvars}" && ${quotedCl}`;
    result = spawnSync('cmd.exe', ['/d', '/s', '/c', cmdLine], { stdio: 'inherit' });
  }

  if (result.status !== 0) {
    console.error(`[build-win-audio] Compilation failed with exit code ${result.status ?? 1}.`);
    process.exit(result.status ?? 1);
  }

  console.log(`[build-win-audio] Built ${outExe}`);
} finally {
  rmSync(tempObjDir, { recursive: true, force: true });
}
