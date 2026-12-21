import assert from 'node:assert/strict';
import test from 'node:test';
import { lowDelayBaselineKey } from './kernel-browser-h264.mjs';

const ue = n => {
  const value = (n + 1).toString(2);
  return value.padStart(2 * value.length - 1, '0');
};

function buildBaselineSps({ vUiNoRestriction = true, truncated = false } = {}) {
  // profile_idc=66 (Baseline), constraint=0, level=31
  let bits = (66).toString(2).padStart(8, '0') + '00000000' + (31).toString(2).padStart(8, '0');
  bits += ue(0); // sps_id
  bits += ue(0); // log2_max_frame_num_minus4
  bits += ue(2); // pic_order_cnt_type = 2
  bits += ue(2); // max_num_ref_frames = 2
  bits += '0';   // gaps_in_frame_num_value_allowed_flag
  bits += ue(79) + ue(49); // width/height in MBs
  bits += '1';   // frame_mbs_only_flag
  bits += '1';   // direct_8x8_inference_flag
  bits += '0';   // frame_cropping_flag
  bits += '1';   // vui_parameters_present_flag
  bits += '00000000'; // aspect/overscan/video_signal/chroma/timing/nal_hrd/vcl_hrd/pic_struct all 0
  if (truncated) {
    bits = bits.slice(0, 32) + '001'; // truncated Exp-Golomb code past end of buffer
  } else {
    bits += vUiNoRestriction ? '01' : '11'; // bitstream_restriction_flag + rbsp_stop_one_bit
  }
  const bytes = [0x67];
  for (let i = 0; i < bits.length; i += 8) {
    const byte = parseInt(bits.slice(i, i + 8).padEnd(8, '0'), 2);
    if (byte <= 3 && bytes.at(-1) === 0 && bytes.at(-2) === 0) bytes.push(3);
    bytes.push(byte);
  }
  return Buffer.from(bytes);
}

test('row 1449: lowDelayBaselineKey strips multi-zero Annex B padding, guards non-string input, and rejects truncated SPS', () => {
  assert.equal(lowDelayBaselineKey(null), null);
  assert.equal(lowDelayBaselineKey(''), '');

  // Multi-zero Annex B padding (00 00 00 00 01) before PPS must still rewrite Baseline SPS to declare low-delay reorder bound.
  const sps = buildBaselineSps();
  const pps = Buffer.from([0x68, 0xce, 0x3c, 0x80]);
  const idr = Buffer.from([0x65, 0x88, 0x80]);
  const padded = Buffer.concat([
    Buffer.from([0, 0, 0, 1]), sps,
    Buffer.from([0, 0, 0, 0, 1]), pps,
    Buffer.from([0, 0, 0, 1]), idr,
  ]).toString('base64');
  const rewritten = lowDelayBaselineKey(padded);
  assert.notEqual(rewritten, padded, 'padded Baseline SPS must be rewritten with bitstream_restriction');
  assert.equal(lowDelayBaselineKey(rewritten), rewritten, 'already-rewritten SPS is idempotent');

  // Truncated SPS and trailing start code must return original stream untouched without throwing.
  const trunc = Buffer.concat([
    Buffer.from([0, 0, 1]), buildBaselineSps({ truncated: true }),
    Buffer.from([0, 0, 1]), pps,
  ]).toString('base64');
  assert.equal(lowDelayBaselineKey(trunc), trunc);
  const trailingStart = Buffer.from([0, 0, 1]).toString('base64');
  assert.equal(lowDelayBaselineKey(trailingStart), trailingStart);
});
