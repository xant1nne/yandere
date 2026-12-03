// Read-only comparison against the supplied build-specific SDK; never opens a process.
import fs from 'node:fs';
import path from 'node:path';
const root = path.resolve(import.meta.dirname, '..');
const dump = process.argv[2];
if (!dump) throw new Error('usage: node tools/audit_command_layout.mjs <include-directory>');
const source = fs.readFileSync(path.join(root, 'src/config/src/signatures/offsets.rs'), 'utf8');
const fields = [
  ['BASE_FORWARD_MOVE', 'cbaseusercmdpb.h', 'forwardmove'],
  ['BASE_SIDE_MOVE', 'cbaseusercmdpb.h', 'leftmove'],
  ['BASE_UP_MOVE', 'cbaseusercmdpb.h', 'upmove'],
  ['BASE_CLIENT_TICK', 'cbaseusercmdpb.h', 'client_tick'],
  ['BASE_RANDOM_SEED', 'cbaseusercmdpb.h', 'random_seed'],
  ['BASE_MOUSE_DX', 'cbaseusercmdpb.h', 'mousedx'],
  ['BASE_MOUSE_DY', 'cbaseusercmdpb.h', 'mousedy'],
  ['BASE_MOVE_CRC', 'cbaseusercmdpb.h', 'move_crc'],
  ['BASE_BUTTON_STATE', 'cbaseusercmdpb.h', 'buttons_pb'],
  ['BASE_VIEW_ANGLES', 'cbaseusercmdpb.h', 'viewangles'],
  ['BASE_SUBTICK_FIELD', 'cbaseusercmdpb.h', 'subtick_moves'],
  ['CMD_BASE_CMD', 'cusercmd.h', 'm_csgoUserCmd_base'],
  ['CMD_HISTORY_COUNT', 'cusercmd.h', 'm_csgoUserCmd_input_history'],
];
const results = fields.map(([alias, file, field]) => {
  const header = fs.readFileSync(path.join(dump, 'engine', file), 'utf8');
  const actual = source.match(new RegExp(`pub const ${alias}: usize = (0x[0-9a-f]+);`, 'i'));
  const expected = header.match(new RegExp(`\\b${field}\\s*=\\s*(0x[0-9a-f]+)`, 'i'));
  if (!actual || !expected) throw new Error(`missing declaration: ${alias}/${field}`);
  // History count is +8 within RepeatedPtrField, not the field's arena pointer.
  const offset = Number(expected[1]) + (alias === 'CMD_HISTORY_COUNT' ? 8 : 0);
  return { alias, source: `engine/${file}::${field}`, actual: Number(actual[1]), expected: offset,
    status: Number(actual[1]) === offset ? 'match' : 'mismatch' };
});
const report = { build: JSON.parse(fs.readFileSync(path.join(dump, 'status.json'), 'utf8')).build_number,
  fields: results };
fs.mkdirSync(path.join(root, 'target'), { recursive: true });
fs.writeFileSync(path.join(root, 'target/command-layout-audit.json'), JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
if (results.some(field => field.status !== 'match')) process.exitCode = 1;
