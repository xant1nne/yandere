# Config: keyvalues3==0.7; offline asset conversion, never opens the game process.
# CP1 tint, CP2.x emission rate, CP3.xyz velocity scale, CP4.xyz gravity scale.
import io
import re
import struct
from pathlib import Path
from uuid import UUID
import keyvalues3 as kv3

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'src/resources/src/weather_particles.rs'
PARTICLES = SOURCE.parent / 'particles'
MAX_PARTICLES = 10000

def convert(blob):
    count = struct.unpack_from('<I', blob, 12)[0]
    table = 8 + struct.unpack_from('<I', blob, 8)[0]
    for index in range(count):
        entry = table + index * 12
        if blob[entry:entry + 4] == b'DATA':
            start = entry + 4 + struct.unpack_from('<I', blob, entry + 4)[0]
            size = struct.unpack_from('<I', blob, entry + 8)[0]
            break
    else:
        raise ValueError('DATA block missing')
    if start + size != len(blob):
        raise ValueError('DATA must be final')
    resource = kv3.read(io.BytesIO(blob[start:start + size]))
    if isinstance(resource.format, UUID):
        resource.format = kv3.Format('vpcf63', resource.format)
    value = resource.value
    value['m_nMaxParticles'] = MAX_PARTICLES
    for emitter in value['m_Emitters']:
        if emitter['_class'] != 'C_OP_ContinuousEmitter':
            raise ValueError('Unexpected emitter')
        rate = emitter['m_flEmitRate']
        rate.update(m_nType='PF_TYPE_CONTROL_POINT_COMPONENT', m_nControlPoint=2,
                    m_nVectorComponent=0, m_nMapType='PF_MAP_TYPE_DIRECT')
    for initializer in value['m_Initializers']:
        if initializer['_class'] == 'C_INIT_VelocityRandom':
            for key in ('m_LocalCoordinateSystemSpeedMin', 'm_LocalCoordinateSystemSpeedMax'):
                velocity = initializer[key]
                if velocity['m_nType'] == 'PVEC_TYPE_LITERAL':
                    velocity['m_vCPValueScale'] = velocity['m_vLiteralValue']
                velocity.update(m_nType='PVEC_TYPE_CP_VALUE', m_nControlPoint=3)
    for operator in value['m_Operators']:
        if operator['_class'] == 'C_OP_BasicMovement' and 'm_Gravity' in operator:
            gravity = operator['m_Gravity']
            if gravity['m_nType'] == 'PVEC_TYPE_LITERAL':
                gravity['m_vCPValueScale'] = gravity['m_vLiteralValue']
            gravity.update(m_nType='PVEC_TYPE_CP_VALUE', m_nControlPoint=4)
    stream = io.BytesIO()
    kv3.write(resource, stream, kv3.ENCODING_BINARY_BLOCK_LZ4)
    data = stream.getvalue()
    check = kv3.read(io.BytesIO(data)).value
    assert all(e['m_flEmitRate']['m_nControlPoint'] == 2 for e in check['m_Emitters'])
    output = bytearray(blob[:start]) + data
    struct.pack_into('<I', output, 0, len(output))
    struct.pack_into('<I', output, entry + 8, len(data))
    return output

source = SOURCE.read_text(encoding='utf-8')
arrays = dict(re.findall(r'pub const (\w+): &\[u8\] = &\[(.*?)\];', source, re.S))
for mode in ('RAIN', 'SNOW', 'STARS'):
    path = PARTICLES / f'weather_{mode.lower()}.vpcf_c'
    blob = (bytes(int(n, 16) for n in re.findall(r'0x([0-9A-Fa-f]{2})', arrays[mode + '_VPCF']))
            if arrays else path.read_bytes())
    path.write_bytes(convert(blob))
    print(f'{path.name}: controlled density/velocity/gravity, round-trip PASS')
SOURCE.write_text('// Config: CP1 tint, CP2 density, CP3 speed, CP4 gravity scale.\n' + ''.join(
    f'pub const {mode}_VPCF: &[u8] = include_bytes!("particles/weather_{mode.lower()}.vpcf_c");\n'
    for mode in ('RAIN', 'SNOW', 'STARS')), encoding='utf-8')
