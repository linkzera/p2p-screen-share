import { describe, expect, it } from 'vitest';
import {
  hideStream,
  isStreamHidden,
  partitionStreamsByVisibility,
  showStream,
  syncRemoteStreamTracks,
  toggleStreamVisibility,
  type StreamLike,
} from './streamVisibility';

describe('streamVisibility', () => {
  it('hides a stream and is idempotent on duplicates', () => {
    const initial: string[] = [];
    const once = hideStream(initial, 'peer-1');
    expect(once).toEqual(['peer-1']);

    const twice = hideStream(once, 'peer-1');
    expect(twice).toBe(once);
  });

  it('shows a stream and returns the same reference if absent', () => {
    const initial = ['peer-1', 'peer-2'];
    expect(showStream(initial, 'peer-3')).toBe(initial);

    const afterShow = showStream(initial, 'peer-1');
    expect(afterShow).toEqual(['peer-2']);
  });

  it('toggles visibility independently per stream', () => {
    let hidden: string[] = [];
    hidden = toggleStreamVisibility(hidden, 'peer-1');
    hidden = toggleStreamVisibility(hidden, 'local');
    expect(isStreamHidden(hidden, 'peer-1')).toBe(true);
    expect(isStreamHidden(hidden, 'local')).toBe(true);
    expect(isStreamHidden(hidden, 'peer-2')).toBe(false);

    hidden = toggleStreamVisibility(hidden, 'peer-1');
    expect(isStreamHidden(hidden, 'peer-1')).toBe(false);
    expect(isStreamHidden(hidden, 'local')).toBe(true);
  });

  it('partitions streams preserving order across all-visible, mixed, and all-hidden', () => {
    const tiles = [{ id: 'local' }, { id: 'peer-1' }, { id: 'peer-2' }];

    expect(partitionStreamsByVisibility(tiles, [])).toEqual({
      visible: tiles,
      hidden: [],
    });

    expect(partitionStreamsByVisibility(tiles, ['peer-1'])).toEqual({
      visible: [{ id: 'local' }, { id: 'peer-2' }],
      hidden: [{ id: 'peer-1' }],
    });

    expect(partitionStreamsByVisibility(tiles, ['local', 'peer-1', 'peer-2'])).toEqual({
      visible: [],
      hidden: tiles,
    });
  });

  it('disables tracks for hidden remote peers and re-enables them when shown', () => {
    const peer1Tracks = [{ enabled: true }, { enabled: true }];
    const peer2Tracks = [{ enabled: true }];
    const remoteStreams: Record<string, StreamLike> = {
      'peer-1': { getTracks: () => peer1Tracks },
      'peer-2': { getTracks: () => peer2Tracks },
      'peer-empty': { getTracks: () => [] },
    };

    syncRemoteStreamTracks(remoteStreams, ['peer-1']);
    expect(peer1Tracks.every((t) => !t.enabled)).toBe(true);
    expect(peer2Tracks.every((t) => t.enabled)).toBe(true);

    syncRemoteStreamTracks(remoteStreams, []);
    expect(peer1Tracks.every((t) => t.enabled)).toBe(true);
    expect(peer2Tracks.every((t) => t.enabled)).toBe(true);
  });
});
