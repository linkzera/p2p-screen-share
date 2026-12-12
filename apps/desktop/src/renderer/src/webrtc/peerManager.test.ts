import { describe, expect, it } from 'vitest';
import { preferStereoOpus } from './peerManager';

describe('preferStereoOpus', () => {
  it('adds stereo=1, sprop-stereo=1, and maxaveragebitrate=128000 to Opus fmtp line', () => {
    const sdp = [
      'v=0',
      'm=audio 9 UDP/TLS/RTP/SAVPF 111 103',
      'a=rtpmap:111 opus/48000/2',
      'a=fmtp:111 minptime=10;useinbandfec=1',
      'a=rtpmap:103 ISAC/16000',
    ].join('\r\n');

    const tuned = preferStereoOpus(sdp);
    expect(tuned).toContain(
      'a=fmtp:111 minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxaveragebitrate=128000',
    );
    expect(tuned).toContain('\r\n');
  });

  it('creates an fmtp line if Opus rtpmap exists without fmtp', () => {
    const sdp = [
      'm=audio 9 UDP/TLS/RTP/SAVPF 111',
      'a=rtpmap:111 opus/48000/2',
    ].join('\n');

    const tuned = preferStereoOpus(sdp);
    expect(tuned).toContain(
      'a=fmtp:111 minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxaveragebitrate=128000',
    );
  });
});
