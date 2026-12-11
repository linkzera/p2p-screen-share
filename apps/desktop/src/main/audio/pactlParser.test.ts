import { describe, expect, it } from 'vitest';
import { parsePactlSinkInputs } from './pactlParser';

describe('parsePactlSinkInputs', () => {
  it('parses valid PipeWire sink-inputs JSON', () => {
    const sample = JSON.stringify([
      {
        index: 23098,
        driver: 'PipeWire',
        properties: {
          'application.name': 'Firefox',
          'media.name': 'YouTube - Music',
          'application.process.id': '4120',
          'application.process.binary': 'firefox',
        },
      },
      {
        index: 23105,
        properties: {
          'application.process.binary': 'spotify',
        },
      },
    ]);

    expect(parsePactlSinkInputs(sample)).toEqual([
      {
        index: 23098,
        appName: 'Firefox',
        mediaName: 'YouTube - Music',
        pid: '4120',
        binary: 'firefox',
      },
      {
        index: 23105,
        appName: 'spotify',
        mediaName: '',
        pid: null,
        binary: 'spotify',
      },
    ]);
  });

  it('skips invalid entries and handles empty or malformed JSON', () => {
    expect(parsePactlSinkInputs('[]')).toEqual([]);
    expect(parsePactlSinkInputs('not-json')).toEqual([]);
    expect(parsePactlSinkInputs('{}')).toEqual([]);
    expect(
      parsePactlSinkInputs(
        JSON.stringify([{ index: -1 }, { index: 'bad' }, { index: 5 }]),
      ),
    ).toEqual([
      {
        index: 5,
        appName: 'Stream #5',
        mediaName: '',
        pid: null,
        binary: null,
      },
    ]);
  });
});
