import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { RENDERER_CSP, isAllowedNavigation, resolveDisplayMediaSource } from './navigation';

describe('navigation guards', () => {
  it('allows only the dev origin when unpackaged', () => {
    expect(isAllowedNavigation('http://localhost:5173/', { isPackaged: false })).toBe(true);
    expect(isAllowedNavigation('http://127.0.0.1:5173/app', { isPackaged: false })).toBe(true);
    expect(isAllowedNavigation('http://localhost:3000/', { isPackaged: false })).toBe(false);
    expect(isAllowedNavigation('https://evil.example.com/', { isPackaged: false })).toBe(false);
    expect(isAllowedNavigation('file:///etc/passwd', { isPackaged: false })).toBe(false);
  });

  it('allows only the bundled renderer file when packaged', () => {
    expect(isAllowedNavigation('file:///opt/Salinha/dist/index.html', { isPackaged: true })).toBe(
      true,
    );
    expect(isAllowedNavigation('file:///opt/Salinha/other.html', { isPackaged: true })).toBe(false);
    expect(isAllowedNavigation('http://localhost:5173/', { isPackaged: true })).toBe(false);
    expect(isAllowedNavigation('https://evil.example.com/', { isPackaged: true })).toBe(false);
    // Malformed percent-encoding must be rejected, not throw.
    expect(isAllowedNavigation('file:///opt/%E0%A4%A/dist/index.html', { isPackaged: true })).toBe(
      false,
    );
  });

  it('resolves only the exact selected source, honoring expiry', () => {
    const sources = [{ id: 'screen:1' }, { id: 'window:2' }];
    expect(resolveDisplayMediaSource(sources, { videoSourceId: 'window:2' })?.id).toBe('window:2');
    // Disappeared source must NOT fall back to the first source.
    expect(resolveDisplayMediaSource(sources, { videoSourceId: 'gone' })).toBeNull();
    expect(resolveDisplayMediaSource(sources, null)).toBeNull();
    expect(
      resolveDisplayMediaSource(
        sources,
        { videoSourceId: 'screen:1' },
        { now: 200, expiresAt: 100 },
      ),
    ).toBeNull();
    expect(
      resolveDisplayMediaSource(sources, { videoSourceId: 'screen:1' }, { now: 50, expiresAt: 100 })
        ?.id,
    ).toBe('screen:1');
  });

  it('keeps the index.html CSP meta in sync with RENDERER_CSP', () => {
    const htmlPath = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      '../renderer/index.html',
    );
    const html = fs.readFileSync(htmlPath, 'utf8');
    expect(html).toContain('http-equiv="Content-Security-Policy"');
    for (const directive of RENDERER_CSP.split(';')
      .map((d) => d.trim())
      .filter(Boolean)) {
      expect(html).toContain(directive);
    }
  });
});
