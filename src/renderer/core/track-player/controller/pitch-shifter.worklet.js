/* global AudioWorkletProcessor, registerProcessor, sampleRate */

const PROCESSOR_NAME = "bakamusic-pitch-shifter";
const MIN_DELAY_SAMPLES = 128;
const DELAY_RANGE_SECONDS = 0.04;
const RING_BUFFER_SECONDS = 0.25;
const PARAMETER_SMOOTHING_SECONDS = 0.02;

// Interleaved source order follows the desktop WAVE speaker masks.
// The 5.1 surround pair maps to the side speakers on wider destinations.
function speakerRoutes(width, outputs) {
    const routes = Array.from({ length: outputs }, () => []);
    const add = (dst, src, gain = 1) => routes[dst].push({ src, gain });
    if (width === outputs) {
        for (let i = 0; i < width; ++i) add(i, i);
        return routes;
    }
    if (width === 1) {
        add(0, 0);
        add(1, 0);
        return routes;
    }
    const order = {
        3: [0, 1, 2],
        4: [0, 1, 4, 5],
        5: [0, 1, 2, 6, 7],
        6: [0, 1, 2, 3, 6, 7],
        7: [0, 1, 2, 3, -1, 6, 7],
    }[width];
    for (let i = 0; i < width; ++i) {
        const speaker = order ? order[i] : i;
        const side = speaker & 1;
        if (outputs <= 2) {
            const shared = speaker === 2 || speaker === 3 || speaker === -1;
            const gain = speaker === 3 ? 0.5 : speaker === 0 || speaker === 1 ? 1 : Math.SQRT1_2;
            if (outputs === 1) add(0, i, shared ? gain : gain / 2);
            else if (shared) {
                add(0, i, gain);
                add(1, i, gain);
            } else add(side, i, gain);
        } else if (speaker === -1) {
            add(4, i, Math.SQRT1_2);
            add(5, i, Math.SQRT1_2);
        } else if (speaker < outputs) {
            add(speaker, i);
        } else if (speaker === 6 || speaker === 7) {
            add(4 + side, i, width >= 8 ? Math.SQRT1_2 : 1);
        } else {
            add((speaker < 10 ? 0 : 4) + side, i, Math.SQRT1_2);
        }
    }
    return routes;
}

class BakaMusicPitchShifterProcessor extends AudioWorkletProcessor {
    static get parameterDescriptors() {
        return [{
            name: "semitones",
            defaultValue: 0,
            minValue: -12,
            maxValue: 12,
            automationRate: "k-rate",
        }];
    }

    constructor() {
        super();
        this.ringLength = Math.max(
            4096,
            Math.ceil(sampleRate * RING_BUFFER_SECONDS),
        );
        this.delayRange = Math.min(
            Math.ceil(sampleRate * DELAY_RANGE_SECONDS),
            this.ringLength - MIN_DELAY_SAMPLES - 2,
        );
        this.channelBuffers = [];
        this.inputWidth = -1;
        this.port.onmessage = ({ data }) => {
            if (data === "reset") this.reset();
        };
        this.reset();
    }

    reset() {
        for (const buffer of this.channelBuffers) buffer.fill(0);
        this.mixGain = 1;
        this.writeIndex = 0;
        this.phase = 0;
        this.currentRatio = 1;
        this.wet = 0;
        this.smoothingFactor = 1 - Math.exp(
            -1 / (sampleRate * PARAMETER_SMOOTHING_SECONDS),
        );
    }

    ensureChannelBuffers(channelCount) {
        while (this.channelBuffers.length < channelCount) {
            this.channelBuffers.push(new Float32Array(this.ringLength));
        }
    }

    readInterpolated(buffer, position) {
        let wrappedPosition = position % this.ringLength;
        if (wrappedPosition < 0) {
            wrappedPosition += this.ringLength;
        }
        const firstIndex = Math.floor(wrappedPosition);
        const secondIndex = (firstIndex + 1) % this.ringLength;
        const fraction = wrappedPosition - firstIndex;
        return buffer[firstIndex]
            + (buffer[secondIndex] - buffer[firstIndex]) * fraction;
    }

    process(inputs, outputs, parameters) {
        const input = inputs[0];
        const output = outputs[0];
        if (!output?.length) {
            return true;
        }

        const frameCount = output[0].length;
        const width = input?.length ?? 0;
        if (width !== this.inputWidth || this.routes?.length !== output.length) {
            this.inputWidth = width;
            this.routes = speakerRoutes(width, output.length);
            this.reset();
        }
        if (!width) {
            for (const channel of output) channel.fill(0);
            return true;
        }

        // Fold before shifting. All speakers share gain and delay phase.
        if (width === output.length) {
            for (let ch = 0; ch < width; ch++) output[ch].set(input[ch]);
        } else {
            for (let ch = 0; ch < output.length; ch++) {
                const dest = output[ch];
                dest.fill(0);
                for (const { src, gain } of this.routes[ch]) {
                    const samples = input[src];
                    for (let i = 0; i < frameCount; i++) dest[i] += samples[i] * gain;
                }
            }
            if (width > output.length) {
                for (let i = 0; i < frameCount; i++) {
                    let peak = 1;
                    for (let ch = 0; ch < output.length; ch++) peak = Math.max(peak, Math.abs(output[ch][i]));
                    this.mixGain = Math.min(1 / peak, this.mixGain + (1 - this.mixGain) * this.smoothingFactor);
                    for (let ch = 0; ch < output.length; ch++) output[ch][i] *= this.mixGain;
                }
            }
        }

        // The parameter is k-rate. At zero only speaker routing is needed.
        const semitones = parameters.semitones[0];
        if (Math.abs(semitones) < 0.001) {
            if (this.wet !== 0) this.reset();
            return true;
        }
        this.ensureChannelBuffers(output.length);
        const targetRatio = 2 ** (semitones / 12);

        for (let frame = 0; frame < frameCount; frame++) {
            this.currentRatio += (targetRatio - this.currentRatio)
                * this.smoothingFactor;
            this.wet += (1 - this.wet) * this.smoothingFactor;

            const secondPhase = (this.phase + 0.5) % 1;
            const shiftUp = this.currentRatio >= 1;
            const firstDelay = MIN_DELAY_SAMPLES + this.delayRange
                * (shiftUp ? 1 - this.phase : this.phase);
            const secondDelay = MIN_DELAY_SAMPLES + this.delayRange
                * (shiftUp ? 1 - secondPhase : secondPhase);
            const firstWindow = 0.5 - 0.5 * Math.cos(2 * Math.PI * this.phase);
            const secondWindow = 1 - firstWindow;

            for (let channel = 0; channel < output.length; channel++) {
                const sample = output[channel][frame];
                const ringBuffer = this.channelBuffers[channel];
                ringBuffer[this.writeIndex] = sample;

                const firstSample = this.readInterpolated(
                    ringBuffer,
                    this.writeIndex - firstDelay,
                );
                const secondSample = this.readInterpolated(
                    ringBuffer,
                    this.writeIndex - secondDelay,
                );
                const shiftedSample = (
                    firstSample * firstWindow + secondSample * secondWindow
                );

                output[channel][frame] = sample * (1 - this.wet)
                    + shiftedSample * this.wet;
            }

            this.writeIndex = (this.writeIndex + 1) % this.ringLength;
            this.phase += Math.abs(1 - this.currentRatio) / this.delayRange;
            if (this.phase >= 1) {
                this.phase -= Math.floor(this.phase);
            }
        }

        return true;
    }
}

registerProcessor(PROCESSOR_NAME, BakaMusicPitchShifterProcessor);
