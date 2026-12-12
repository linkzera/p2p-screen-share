import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

interface DesktopPackageJson {
  version?: string;
  engines?: { node?: string };
  devDependencies?: { electron?: string };
  build: {
    productName?: string;
    electronVersion?: string;
    linux?: { artifactName?: string };
    nsis?: { artifactName?: string };
    portable?: { artifactName?: string };
    mac?: { artifactName?: string };
  };
}

interface SimplePackageJson {
  version?: string;
  engines?: { node?: string };
}

const packageJsonPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../../package.json',
);
const pkg = JSON.parse(fs.readFileSync(packageJsonPath, 'utf8')) as DesktopPackageJson;

const GITHUB_SAFE_PATTERN = /^[A-Za-z0-9._\-${}]+$/;

describe('electron-builder artifactName configuration', () => {
  const targets = [
    ['linux', pkg.build.linux?.artifactName],
    ['nsis', pkg.build.nsis?.artifactName],
    ['portable', pkg.build.portable?.artifactName],
    ['mac', pkg.build.mac?.artifactName],
  ] as const;

  it.each(targets)(
    '%s defines a GitHub-safe artifactName without spaces',
    (_target, artifactName) => {
      expect(artifactName).toBeTruthy();
      expect(artifactName).not.toMatch(/\s/);
      expect(artifactName).not.toContain('${productName}');
      expect(artifactName).toMatch(GITHUB_SAFE_PATTERN);
      expect(artifactName).toMatch(/\.\$\{ext\}$/);
    },
  );

  it('uses distinct artifactName templates for nsis and portable Windows targets', () => {
    expect(pkg.build.nsis?.artifactName).not.toBe(pkg.build.portable?.artifactName);
  });
});

describe('package version synchronization', () => {
  const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
  const readPkg = (rel: string): SimplePackageJson =>
    JSON.parse(fs.readFileSync(path.join(rootDir, rel), 'utf8')) as SimplePackageJson;

  it('keeps every workspace version in sync with the desktop version (single source of truth)', () => {
    for (const rel of [
      'package.json',
      'packages/shared/package.json',
      'apps/signaling/package.json',
    ]) {
      expect(readPkg(rel).version, rel).toBe(pkg.version);
    }
  });

  it('pins build.electronVersion to the installed electron devDependency', () => {
    const range = pkg.devDependencies?.electron ?? '';
    const expected = range.replace(/^[\^~>=<\s]+/, '').split(/\s+/)[0];
    expect(pkg.build.electronVersion).toBe(expected);
  });

  it('declares a Node engines floor in every package', () => {
    for (const rel of [
      'package.json',
      'packages/shared/package.json',
      'apps/signaling/package.json',
      'apps/desktop/package.json',
    ]) {
      expect(readPkg(rel).engines?.node, rel).toBe('>=20.0.0');
    }
  });
});
