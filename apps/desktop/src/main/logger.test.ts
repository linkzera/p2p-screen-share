import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { FileLogger } from './logger';

describe('FileLogger', () => {
  it('appends sanitized lines and includes serializable meta', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'salinha-log-'));
    const logger = new FileLogger(dir);
    logger.info('audio', 'captura\niniciada', { mode: 'system' });
    logger.error('webrtc', 'falhou');

    const content = fs.readFileSync(path.join(dir, 'salinha.log'), 'utf8');
    const lines = content.trim().split('\n');
    expect(lines).toHaveLength(2);
    expect(lines[0]).toContain('[info] [audio] captura iniciada');
    expect(lines[0]).toContain('"mode":"system"');
    expect(lines[1]).toContain('[error] [webrtc] falhou');
  });

  it('rotates the log file when it exceeds the size cap', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'salinha-log-'));
    const logger = new FileLogger(dir);
    const file = path.join(dir, 'salinha.log');
    fs.writeFileSync(file, 'x'.repeat(1024 * 1024 + 10));

    logger.warn('main', 'rotacionou');

    expect(fs.existsSync(`${file}.1`)).toBe(true);
    expect(fs.readFileSync(file, 'utf8')).toContain('rotacionou');
  });
});
