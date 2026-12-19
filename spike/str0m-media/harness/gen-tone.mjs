// A 10 s stereo 48 kHz float32 WAV (what the App's pipe gives FFmpeg): 440 Hz with a 3 Hz tremolo and a 660 Hz overtone.
import { writeFileSync } from 'node:fs';
const [out] = process.argv.slice(2);
const rate = 48000, secs = 10, n = rate * secs;
const data = Buffer.alloc(n * 2 * 4);
for (let i = 0; i < n; i++) {
  const t = i / rate;
  const v = 0.35 * Math.sin(2 * Math.PI * 440 * t) * (0.6 + 0.4 * Math.sin(2 * Math.PI * 3 * t)) + 0.15 * Math.sin(2 * Math.PI * 660 * t);
  data.writeFloatLE(v, i * 8); data.writeFloatLE(v, i * 8 + 4);
}
const h = Buffer.alloc(44);
h.write('RIFF', 0); h.writeUInt32LE(36 + data.length, 4); h.write('WAVEfmt ', 8); h.writeUInt32LE(16, 16);
h.writeUInt16LE(3, 20); h.writeUInt16LE(2, 22); h.writeUInt32LE(rate, 24); h.writeUInt32LE(rate * 8, 28); h.writeUInt16LE(8, 32); h.writeUInt16LE(32, 34);
h.write('data', 36); h.writeUInt32LE(data.length, 40);
writeFileSync(out, Buffer.concat([h, data]));
