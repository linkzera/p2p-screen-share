import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

interface DesktopPackageJson {
  build: {
    productName?: string;
    linux?: { artifactName?: string };
    nsis?: { artifactName?: string };
    portable?: { artifactName?: string };
    mac?: { artifactName?: string };
  };
}

const packageJsonPath = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../package.json');
const pkg = JSON.parse(fs.readFileSync(packageJsonPath, 'utf8')) as DesktopPackageJson;

const GITHUB_SAFE_PATTERN = /^[A-Za-z0-9._\-${}]+$/;

describe('electron-builder artifactName configuration', () => {
  const targets = [
    ['linux', pkg.build.linux?.artifactName],
    ['nsis', pkg.build.nsis?.artifactName],
    ['portable', pkg.build.portable?.artifactName],
    ['mac', pkg.build.mac?.artifactName],
  ] as const;

  it.each(targets)('%s defines a GitHub-safe artifactName without spaces', (_target, artifactName) => {
    expect(artifactName).toBeTruthy();
    expect(artifactName).not.toMatch(/\s/);
    expect(artifactName).not.toContain('${productName}');
    expect(artifactName).toMatch(GITHUB_SAFE_PATTERN);
    expect(artifactName).toMatch(/\.\$\{ext\}$/);
  });

  it('uses distinct artifactName templates for nsis and portable Windows targets', () => {
    expect(pkg.build.nsis?.artifactName).not.toBe(pkg.build.portable?.artifactName);
  });
});
