// Offline inspection of the installed build; never opens the game process.
import fs from 'node:fs';
const path = 'C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/bin/win64/client.dll';
const b = fs.readFileSync(path), nt = b.readUInt32LE(60), op = nt + 24;
const sections = [];
for (let i=0;i<b.readUInt16LE(nt+6);i++) {
  const p=op+b.readUInt16LE(nt+20)+i*40;
  sections.push({rva:b.readUInt32LE(p+12),raw:b.readUInt32LE(p+20),size:b.readUInt32LE(p+16),code:!!(b.readUInt32LE(p+36)&0x20000000)});
}
const patterns=fs.readFileSync('src/config/src/signatures/patterns.rs','utf8');
const extra = 'pub const SIG_TRACE_RAY_REFERENCE: &str = "48 89 54 24 ? 48 89 4C 24 ? 55 53 56 57 41 56 41 57 48 8D AC 24 ? ? ? ? B8 E8 24 00 00";';
const raw=rva=>{const s=sections.find(s=>rva>=s.rva&&rva<s.rva+s.size);return s.raw+rva-s.rva;};
const imageBase=b.readBigUInt64LE(op+24);
for(let i=0;i<28;i++) console.log('input slot',i,'0x'+Number(b.readBigUInt64LE(raw(0x1c9d4b0+i*8))-imageBase).toString(16));
for (const [,name,text] of (patterns+extra).matchAll(/pub const (SIG_TRACE_\w+): &str =\s*"([^"]+)"/g)) {
  const p=text.split(' ').map(x=>x.includes('?')?null:parseInt(x,16));
  const anchor=Buffer.from(p.slice(0,p.indexOf(null)<0?p.length:p.indexOf(null)));
  const hits=[];
  for (const s of sections.filter(s=>s.code)) {
    for(let at=s.raw;(at=b.indexOf(anchor,at))>=0&&at<s.raw+s.size;at++) {
      if(p.every((v,i)=>v===null||b[at+i]===v)) hits.push(s.rva+at-s.raw);
    }
  }
  console.log(name,hits.map(x=>'0x'+x.toString(16)).join(' '));
}
for (const target of [0xce6c20,0xb97500]) {
  const hits=[];
  for(const s of sections.filter(s=>s.code)) for(let p=s.raw;p<s.raw+s.size-5;p++) {
    if(b[p]===0xe8&&s.rva+p-s.raw+5+b.readInt32LE(p+1)===target) hits.push(s.rva+p-s.raw);
  }
  console.log('calls to 0x'+target.toString(16),hits.map(x=>'0x'+x.toString(16)).join(' '));
}
