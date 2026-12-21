// Mac VideoToolbox's quality mode emits Baseline (no B pictures) without a
// reorder bound. A decoder can then wait for more pictures than our three
// outstanding credits permit. Declare display order in the SPS, leaving the
// encoded pictures, crop, timing and colour fields alone (H.264 Annex E).
const startCode = Buffer.from([0, 0, 1]);
const bits = byte => byte.toString(2).padStart(8, '0');
const ue = n => {
  const value = (n + 1).toString(2);
  return value.padStart(2 * value.length - 1, '0');
};

function baselineSps(nal) {
  if (nal.length < 5 || nal.length > 256 || nal[1] !== 66) return null;
  let input = '';
  for (let i = 1; i < nal.length; i++) {
    if (nal[i] === 3 && nal[i-1] === 0 && nal[i-2] === 0) continue;
    input += bits(nal[i]);
  }
  let at = 24, overflow = false; // profile, constraint flags and level
  const flag = () => {
    if (at >= input.length) { overflow = true; return false; }
    return input[at++] === '1';
  };
  const readUE = () => {
    const one = input.indexOf('1', at);
    const end = one + 1 + (one - at);
    if (one < at || one - at > 31 || end > input.length) { overflow = true; at = input.length; return -1; }
    at = end;
    return parseInt(input.slice(one, at), 2) - 1;
  };
  readUE(); // parameter set id
  readUE(); // log2_max_frame_num_minus4
  const order = readUE();
  if (order === 0) readUE();
  else if (order !== 2) return null;
  const references = readUE();
  if (references < 1 || references > 16) return null;
  flag(); // gaps_in_frame_num_value_allowed_flag
  readUE(); readUE(); // width and height in macroblocks
  if (!flag()) return null; // only progressive pictures
  flag(); // direct_8x8_inference_flag
  if (flag()) for (let i = 0; i < 4; i++) readUE(); // crop
  if (!flag()) return null; // no VUI
  if (flag()) { // aspect ratio
    const extended = input.slice(at, at + 8) === '11111111';
    at += extended ? 40 : 8;
  }
  if (flag()) flag(); // overscan
  if (flag()) { at += 4; if (flag()) at += 24; } // signal type and colour
  if (flag()) { readUE(); readUE(); } // chroma location
  if (flag()) at += 65; // timing
  if (flag() || flag()) return null; // unsupported HRD parameters
  flag(); // pic_struct_present_flag
  // Only replace an absent restriction followed by a valid RBSP stop bit.
  if (overflow || at >= input.length || !/^010{0,7}$/.test(input.slice(at))) return null;
  const output = input.slice(0, at) + '11' + [0, 0, 16, 16, 0, references].map(ue).join('') + '1';
  const data = [nal[0]];
  for (let i = 0; i < output.length; i += 8) {
    const byte = parseInt(output.slice(i, i + 8).padEnd(8, '0'), 2);
    if (byte <= 3 && data.at(-1) === 0 && data.at(-2) === 0) data.push(3);
    data.push(byte);
  }
  return Buffer.from(data);
}

export function lowDelayBaselineKey(data) {
  if (typeof data !== 'string' || !data) return data;
  const bytes = Buffer.from(data, 'base64');
  const header = bytes.subarray(0, 4096);
  let offset = header.indexOf(startCode);
  while (offset >= 0) {
    const begin = offset + startCode.length;
    if (begin >= bytes.length) break;
    const next = header.indexOf(startCode, begin);
    const type = bytes[begin] & 31;
    if (type === 1 || type === 5 || next < 0) break;
    if (type === 7) {
      let end = next;
      while (end > begin && bytes[end - 1] === 0) end--;
      const sps = baselineSps(bytes.subarray(begin, end));
      if (!sps) break;
      return Buffer.concat([bytes.subarray(0, begin), sps, bytes.subarray(end)]).toString('base64');
    }
    offset = next;
  }
  return data;
}
