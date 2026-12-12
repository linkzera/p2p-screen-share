export interface TrackLike {
  enabled: boolean;
}

export interface StreamLike {
  getTracks(): TrackLike[];
}

export function isStreamHidden(hiddenIds: readonly string[], streamId: string): boolean {
  return hiddenIds.includes(streamId);
}

export function hideStream(hiddenIds: readonly string[], streamId: string): string[] {
  if (hiddenIds.includes(streamId)) {
    return hiddenIds as string[];
  }
  return [...hiddenIds, streamId];
}

export function showStream(hiddenIds: readonly string[], streamId: string): string[] {
  if (!hiddenIds.includes(streamId)) {
    return hiddenIds as string[];
  }
  return hiddenIds.filter((id) => id !== streamId);
}

export function toggleStreamVisibility(hiddenIds: readonly string[], streamId: string): string[] {
  return isStreamHidden(hiddenIds, streamId)
    ? showStream(hiddenIds, streamId)
    : hideStream(hiddenIds, streamId);
}

export function partitionStreamsByVisibility<T extends { id: string }>(
  tiles: readonly T[],
  hiddenIds: readonly string[],
): { visible: T[]; hidden: T[] } {
  const hiddenSet = new Set(hiddenIds);
  const visible: T[] = [];
  const hidden: T[] = [];

  for (const tile of tiles) {
    if (hiddenSet.has(tile.id)) {
      hidden.push(tile);
    } else {
      visible.push(tile);
    }
  }

  return { visible, hidden };
}

/**
 * Enables or disables inbound remote stream tracks based on whether each peer's stream is hidden.
 */
export function syncRemoteStreamTracks(
  remoteStreams: Record<string, StreamLike>,
  hiddenIds: readonly string[],
): void {
  const hiddenSet = new Set(hiddenIds);

  for (const [peerId, stream] of Object.entries(remoteStreams)) {
    const shouldEnable = !hiddenSet.has(peerId);
    for (const track of stream.getTracks()) {
      if (track.enabled !== shouldEnable) {
        track.enabled = shouldEnable;
      }
    }
  }
}
