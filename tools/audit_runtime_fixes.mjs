// Offline PE inspection only. No process access or game execution.
import fs from 'node:fs';
import {execFileSync} from 'node:child_process';
const client = 'C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/bin/win64/client.dll';
const dumpbin = 'C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.52.37025/bin/Hostx64/x64/dumpbin.exe';
const b = fs.readFileSync(client), nt = b.readUInt32LE(60), op = nt + 24;
const base = Number(b.readBigUInt64LE(op + 24));
const sections = [];
for (let i=0;i<b.readUInt16LE(nt+6);i++) {
    const p=op+b.readUInt16LE(nt+20)+i*40;
    sections.push({rva:b.readUInt32LE(p+12),raw:b.readUInt32LE(p+20),size:b.readUInt32LE(p+16),code:!!(b.readUInt32LE(p+36)&0x20000000)});
}
const raw = rva => {const s=sections.find(s=>rva>=s.rva&&rva<s.rva+s.size);return s ? s.raw+rva-s.rva : null;};
const rva = p => {const s=sections.find(s=>p>=s.raw&&p<s.raw+s.size);return s ? s.rva+p-s.raw : null;};
const hex = n => '0x'+n.toString(16);
function disasm(start,end) { console.log(execFileSync(dumpbin,['/DISASM:NOBYTES',`/RANGE:${hex(base+start)},${hex(base+end)}`,client],{encoding:'utf8',maxBuffer:4*1024*1024})); }
if (process.argv[2]==='callers') {
    const target=Number(process.argv[3]);
    for(const s of sections.filter(s=>s.code)) for(let p=s.raw;p<s.raw+s.size-5;p++) {
        if(b[p]===0xe8&&s.rva+p-s.raw+5+b.readInt32LE(p+1)===target) {
            const at=s.rva+p-s.raw; console.log('CALLER',hex(at)); disasm(at-12,at+12);
        }
    }
} else if (process.argv[2]==='hidehud') {
    for(const s of sections.filter(s=>s.code)) for(let p=s.raw;p<s.raw+s.size-8;p++) {
        if(b[p]===0xc0&&b[p+1]===0x13&&b[p+2]===0&&b[p+3]===0) {
            const at=s.rva+p-s.raw;
            console.log('HUD FIELD ACCESS',hex(at));
            disasm(at-5,at+26);
        }
    }
} else if (process.argv[2]==='function') {
    const target=Number(process.argv[3]);
    const exception=raw(b.readUInt32LE(op+112+3*8)), size=b.readUInt32LE(op+116+3*8);
    for(let p=exception;p<exception+size;p+=12) {
        const start=b.readUInt32LE(p),end=b.readUInt32LE(p+4);
        if(target>=start&&target<end) {
            console.log('FUNCTION',hex(start),hex(end));
            disasm(process.argv[4]==='end'?Math.max(start,end-600):start,end);
            break;
        }
    }
} else if (process.argv[2]==='range') {
    disasm(Number(process.argv[3]),Number(process.argv[4]));
} else {
    for (const target of [0x87f0a0,0x8859b0]) {
        console.log('CALLERS',hex(target));
        for(const s of sections.filter(s=>s.code)) for(let p=s.raw;p<s.raw+s.size-5;p++) {
            if(b[p]===0xe8&&s.rva+p-s.raw+5+b.readInt32LE(p+1)===target) console.log(hex(s.rva+p-s.raw));
        }
    }
    for (const text of ['HudScope','hud_scope','scope_line','scope_blur','scope_arc']) {
        let at=-1;
        while((at=b.indexOf(Buffer.from(text),at+1))>=0) {
            const addr=rva(at); if(addr===null)continue;
            console.log('STRING',text,hex(addr));
            for(const s of sections.filter(s=>s.code)) for(let p=s.raw;p<s.raw+s.size-7;p++) {
                if((b[p]===0x48||b[p]===0x4c)&&b[p+1]===0x8d&&(b[p+2]&0xc7)===5&&s.rva+p-s.raw+7+b.readInt32LE(p+3)===addr)console.log('LEA',hex(s.rva+p-s.raw));
            }
        }
    }
}
