class PcmRingBufferProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    // 48kHz stereo * 0.25s = 12000 frames (24000 interleaved float32 samples)
    this.capacityFrames = 12000;
    this.left = new Float32Array(this.capacityFrames);
    this.right = new Float32Array(this.capacityFrames);
    this.writeIndex = 0;
    this.readIndex = 0;
    this.availableFrames = 0;

    this.port.onmessage = (event) => {
      const interleaved = event.data;
      if (!(interleaved instanceof Float32Array)) return;
      const frameCount = Math.floor(interleaved.length / 2);

      for (let i = 0; i < frameCount; i++) {
        this.left[this.writeIndex] = interleaved[i * 2];
        this.right[this.writeIndex] = interleaved[i * 2 + 1];
        this.writeIndex = (this.writeIndex + 1) % this.capacityFrames;

        if (this.availableFrames < this.capacityFrames) {
          this.availableFrames++;
        } else {
          // Drop oldest frame on overflow to keep latency bounded
          this.readIndex = (this.readIndex + 1) % this.capacityFrames;
        }
      }
    };
  }

  process(_inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length === 0) return true;

    const outLeft = output[0];
    const outRight = output[1] || output[0];
    const framesNeeded = outLeft.length;

    for (let i = 0; i < framesNeeded; i++) {
      if (this.availableFrames > 0) {
        outLeft[i] = this.left[this.readIndex];
        outRight[i] = this.right[this.readIndex];
        this.readIndex = (this.readIndex + 1) % this.capacityFrames;
        this.availableFrames--;
      } else {
        outLeft[i] = 0;
        outRight[i] = 0;
      }
    }

    return true;
  }
}

registerProcessor('pcm-ring-buffer-processor', PcmRingBufferProcessor);
