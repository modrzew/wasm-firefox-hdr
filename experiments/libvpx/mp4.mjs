// The same one-sample MP4 layout as src/mp4.rs, with a `vp09` sample entry: `vpcC` (VP Codec ISO
// Media File Format Binding v1.0, version 1) and, unless colr is false, an `nclx` `colr` box.
// BT.2020 primaries (9), PQ (16), BT.2020 NCL (9), limited range, 10-bit 4:2:0.
const be = (n, v) => { const b = Buffer.alloc(n); n === 1 ? b.writeUInt8(v) : n === 2 ? b.writeUInt16BE(v) : b.writeUInt32BE(v >>> 0); return b; };
const box = (name, ...parts) => { const body = Buffer.concat(parts); return Buffer.concat([be(4, body.length + 8), Buffer.from(name, 'latin1'), body]); };
const full = (name, version, flags, ...parts) => box(name, be(4, (version << 24) | flags), ...parts);
const IDENTITY = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000].map((v) => be(4, v));
export function vp9Level(w, h) {
  const p = w * h;
  return p <= 2228224 ? 41 : p <= 8912896 ? 50 : p <= 35651584 ? 60 : 62;
}
export function writeVp9Mp4({ width, height, frame, colr = true, durationMs = 1000 }) {
  const d = durationMs;
  const vpcc = full('vpcC', 1, 0, Buffer.from([2, vp9Level(width, height), (10 << 4) | (0 << 1) | 0, 9, 16, 9]), be(2, 0));
  const nclx = colr ? box('colr', Buffer.from('nclx'), be(2, 9), be(2, 16), be(2, 9), be(1, 0)) : Buffer.alloc(0);
  const entry = box('vp09', Buffer.alloc(6), be(2, 1), Buffer.alloc(16), be(2, width), be(2, height),
    be(4, 0x480000), be(4, 0x480000), be(4, 0), be(2, 1), Buffer.alloc(32), be(2, 0x18), be(2, 0xffff), vpcc, nclx);
  const stco = (offset) => full('stco', 0, 0, be(4, 1), be(4, offset));
  const moov = (offset) => box('moov',
    full('mvhd', 0, 0, be(4, 0), be(4, 0), be(4, 1000), be(4, d), be(4, 0x10000), be(2, 0x100), Buffer.alloc(10), ...IDENTITY, Buffer.alloc(24), be(4, 2)),
    box('trak',
      full('tkhd', 0, 3, be(4, 0), be(4, 0), be(4, 1), be(4, 0), be(4, d), Buffer.alloc(8), be(2, 0), be(2, 0), be(2, 0), be(2, 0), ...IDENTITY, be(4, width << 16), be(4, height << 16)),
      box('mdia',
        full('mdhd', 0, 0, be(4, 0), be(4, 0), be(4, 1000), be(4, d), be(2, 0x55c4), be(2, 0)),
        full('hdlr', 0, 0, be(4, 0), Buffer.from('vide'), Buffer.alloc(12), Buffer.from('VideoHandler\0')),
        box('minf', full('vmhd', 0, 1, Buffer.alloc(8)),
          box('dinf', full('dref', 0, 0, be(4, 1), full('url ', 0, 1))),
          box('stbl', full('stsd', 0, 0, be(4, 1), entry),
            full('stts', 0, 0, be(4, 1), be(4, 1), be(4, d)),
            full('stsc', 0, 0, be(4, 1), be(4, 1), be(4, 1), be(4, 1)),
            full('stsz', 0, 0, be(4, 0), be(4, 1), be(4, frame.length)),
            stco(offset))))));
  const ftyp = box('ftyp', Buffer.from('isom'), be(4, 0x200), Buffer.from('isomiso2vp09mp41'));
  const offset = ftyp.length + moov(0).length + 8;
  return Buffer.concat([ftyp, moov(offset), box('mdat', frame)]);
}
