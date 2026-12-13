import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const cssPath = path.resolve(path.dirname(fileURLToPath(import.meta.url)), 'styles.css');
const css = fs.readFileSync(cssPath, 'utf8');

/** Returns the declaration block for an exact selector, or fails the lookup. */
function ruleFor(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`${escaped}\\s*\\{([^}]*)\\}`));
  if (!match) throw new Error(`CSS rule not found: ${selector}`);
  return match[1];
}

describe('stream tile text overflow', () => {
  it('lets the tile header wrap instead of clipping actions off the tile', () => {
    const header = ruleFor('.stream-tile-header');
    expect(header).toMatch(/flex-wrap:\s*wrap/);
  });

  it('lets the title shrink so the name and pills truncate instead of overflowing', () => {
    expect(ruleFor('.stream-tile-title')).toMatch(/min-width:\s*0/);
    expect(ruleFor('.stream-tile-title')).toMatch(/flex:\s*1\s+1\s+\d+px/);

    const name = ruleFor('.stream-tile-name');
    expect(name).toMatch(/min-width:\s*0/);
    expect(name).toMatch(/overflow:\s*hidden/);
    expect(name).toMatch(/text-overflow:\s*ellipsis/);
  });

  it('keeps status pills on one line with ellipsis instead of wrapping word by word', () => {
    const pill = ruleFor('.status-pill');
    expect(pill).toMatch(/white-space:\s*nowrap/);
    expect(pill).toMatch(/overflow:\s*hidden/);
    expect(pill).toMatch(/text-overflow:\s*ellipsis/);
    expect(pill).toMatch(/min-width:\s*0/);
  });

  it('wraps tile actions and footer controls instead of pushing them outside the tile', () => {
    expect(ruleFor('.stream-tile-actions')).toMatch(/flex-wrap:\s*wrap/);
    expect(ruleFor('.stream-tile-footer')).toMatch(/flex-wrap:\s*wrap/);
  });

  it('truncates long participant names inside their chips', () => {
    expect(ruleFor('.participant-chip')).toMatch(/max-width:\s*100%/);

    const name = ruleFor('.participant-name');
    expect(name).toMatch(/min-width:\s*0/);
    expect(name).toMatch(/overflow:\s*hidden/);
    expect(name).toMatch(/text-overflow:\s*ellipsis/);
    expect(name).toMatch(/white-space:\s*nowrap/);
  });
});

describe('stream tile focus styling', () => {
  it('does not draw a frame around the shared screen tile', () => {
    expect(ruleFor('.stream-tile')).not.toMatch(/\bborder(?:-color)?\s*:/);
  });

  it('does not add a colored border or shadow around the focused shared stream', () => {
    expect(css).not.toMatch(
      /\.streams-grid\.has-focus\s+\.stream-tile\.is-focused\s*\{[^}]*\b(?:border(?:-color)?|outline|box-shadow)\s*:/,
    );
  });

  it('keeps focus rings on interactive controls', () => {
    expect(css).toMatch(
      /\.btn:focus-visible,[\s\S]*?\.source-tile:focus-visible\s*\{[^}]*box-shadow:\s*var\(--focus-ring\)/,
    );
    expect(ruleFor('.source-tile.selected')).toMatch(/border-color:\s*var\(--accent\)/);
    expect(css).toMatch(
      /\.input:focus-visible,\s*\.select:focus-visible\s*\{[^}]*box-shadow:\s*var\(--focus-ring\)/,
    );
  });
});
