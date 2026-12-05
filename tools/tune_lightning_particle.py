# Config: offline particle edit; keyvalues3==0.7; never opens a game process.
import io
import struct
from uuid import UUID
from pathlib import Path
import keyvalues3 as kv3

path = Path('src/resources/src/particles/lightning_tracer.vpcf_c')
blob = path.read_bytes()
header = bytearray(blob)
block_count = struct.unpack_from('<I', blob, 12)[0]
block_table = 8 + struct.unpack_from('<I', blob, 8)[0]
for index in range(block_count):
    entry = block_table + index * 12
    if blob[entry:entry + 4] == b'DATA':
        start = entry + 4 + struct.unpack_from('<I', blob, entry + 4)[0]
        length = struct.unpack_from('<I', blob, entry + 8)[0]
        break
else:
    raise ValueError('Particle has no DATA block')
if start + length != len(blob):
    raise ValueError('DATA must be the final block')
resource = kv3.read(io.BytesIO(blob[start:start + length]))
if isinstance(resource.format, UUID):
    resource.format = kv3.Format('vpcf63', resource.format)
renderers = resource.value['m_Renderers']
if not renderers or any(r['_class'] != 'C_OP_RenderRopes' for r in renderers):
    raise ValueError('Expected native world-space rope renderers')
for renderer in renderers:
    renderer['m_bDisableZBuffering'] = False
    renderer['m_bOnlyRenderInEffectsBloomPass'] = False
stream = io.BytesIO()
kv3.write(resource, stream, kv3.ENCODING_BINARY_BLOCK_LZ4)
data = stream.getvalue()
check = kv3.read(io.BytesIO(data))
assert all(not r['m_bDisableZBuffering'] for r in check.value['m_Renderers'])
output = header[:start] + data
struct.pack_into('<I', output, 0, len(output))
struct.pack_into('<I', output, entry + 8, len(data))
path.write_bytes(output)
print(f'{path}: {len(renderers)} depth-tested rope renderers, {len(output)} bytes')
