// Config: offline PE inspection only; no target process is opened.
import fs from 'node:fs';
const file = 'C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/bin/win64/client.dll';
const b=fs.readFileSync(file),nt=b.readUInt32LE(60),op=nt+24,table=op+b.readUInt16LE(nt+20),sections=[];
for(let i=0;i<b.readUInt16LE(nt+6);i++){const a=table+40*i;sections.push({rva:b.readUInt32LE(a+12),raw:b.readUInt32LE(a+20),size:b.readUInt32LE(a+16)});}
const imageBase=b.readBigUInt64LE(op+24);
for(const s of sections){for(let at=s.raw;at<s.raw+s.size-5;at++){
 if(b[at]===0xe8 && s.rva+at-s.raw+5+b.readInt32LE(at+1)===0xd0c890)
 console.log('viewmodel call','0x'+(s.rva+at-s.raw).toString(16));
}}
const scene=fs.readFileSync(file.replace('csgo/bin/win64/client.dll','bin/win64/scenesystem.dll'));
const filesystem=fs.readFileSync(file.replace('csgo/bin/win64/client.dll','bin/win64/filesystem_stdio.dll'));
const fsNt=filesystem.readUInt32LE(60),fsOp=fsNt+24,fsTable=fsOp+filesystem.readUInt16LE(fsNt+20),fsSections=[];
for(let i=0;i<filesystem.readUInt16LE(fsNt+6);i++){const a=fsTable+i*40;fsSections.push({rva:filesystem.readUInt32LE(a+12),raw:filesystem.readUInt32LE(a+20),size:filesystem.readUInt32LE(a+16)});}
const fsRaw=rva=>{const s=fsSections.find(s=>rva>=s.rva&&rva<s.rva+s.size);return s?s.raw+rva-s.rva:null;};
for(const s of fsSections){let at=s.raw;while((at=filesystem.indexOf(Buffer.from([0,0x48,0x89,7,0x48,0x8d,5]),at))>=0&&at<s.raw+s.size){
 const start=at++,slot=s.rva+start-s.raw+11+filesystem.readInt32LE(start+7);
 const target=Number(filesystem.readBigUInt64LE(fsRaw(slot))-filesystem.readBigUInt64LE(fsOp+24));
 console.log('filesystem slot','0x'+slot.toString(16),'target','0x'+target.toString(16));
 for(const sec of fsSections)for(let a=sec.raw;a<sec.raw+sec.size-5;a++)if(filesystem[a]===0xe8&&sec.rva+a-sec.raw+5+filesystem.readInt32LE(a+1)===target)console.log('filesystem call','0x'+(sec.rva+a-sec.raw).toString(16));
}}
const sceneNt=scene.readUInt32LE(60),sceneTable=sceneNt+24+scene.readUInt16LE(sceneNt+20);
for(let i=0;i<scene.readUInt16LE(sceneNt+6);i++){
 const a=sceneTable+i*40,rva=scene.readUInt32LE(a+12),start=scene.readUInt32LE(a+20),end=start+scene.readUInt32LE(a+16);
 let at=start;
 const tail=Buffer.from([0x44,0x0f,0x28,0x5c,0x24,0x60]);
 while((at=scene.indexOf(tail,at))>=0&&at<end){if(scene[at-5]===0xe8)console.log('old light pattern','0x'+(rva+at-5-start).toString(16),'target','0x'+(rva+at-start+scene.readInt32LE(at-4)).toString(16));at++;}
}
const raw=rva=>{const s=sections.find(s=>rva>=s.rva&&rva<s.rva+s.size);return s?s.raw+rva-s.rva:null;};
const definitions={
  player_bbox:['48 89 74 24 18 55 57 41 54 41 55 41 56 48 8D AC 24',null,0],
  movement_filter:['00 00 41 B8 00 01 00 00 E8 ? ? ? ? 4C 39 7F 38',null,0],
  spread:['48 63 91 ? ? ? ? 48 8B 81 ? ? ? ? 85 D2 78 ? 48 83 FA 02 73 ? F3 0F 10 84 90 50 07 00 00 C3 F3 0F 10 80 50 07 00 00 C3',null,0],
  inaccuracy:['48 89 5C 24 ? 55 56 57 48 81 EC ? ? ? ? 44 0F 29 84 24',null,0],
  seed:['48 89 5C 24 08 57 48 81 EC F0 00 00 00 F3 0F 10 0A 48 8D 8C 24 10 01 00 00 41 8B D8 48 8B FA E8 ? ? ? ? F3 0F 10 4F 04',null,0],
  spread_calculate:['28 F3 44 0F 11 44 24 20 E8 ? ? ? ? 48 8D 85 B0 00 00 00',null,0],
  view:['A8 00 00 00 48 8D 05 ? ? ? ? 4C 89 74 24 20',7,120],
  angles:['FF FF FF FF 48 8D 05 ? ? ? ? 48 89 0D ? ? ? ?',7,64],
  viewmodel:['40 53 48 83 EC 60 48 8B 41 08 49 8B D8 8B 48 30 48 C1 E9 0C F6 C1 01 0F 85 48 01 00 00 41 B8 07',null,0],
};
for(const [name,[text,disp,offset]]of Object.entries(definitions)){
 const p=text.split(' ').map(x=>x==='?'?null:parseInt(x,16)),anchor=Buffer.from(p.slice(0,p.findIndex(x=>x===null)<0?p.length:p.findIndex(x=>x===null))),hits=[];
 for(const s of sections){let at=s.raw;while((at=b.indexOf(anchor,at))>=0&&at<s.raw+s.size){const start=at++;if(p.every((x,i)=>x===null||b[start+i]===x))hits.push(s.rva+start-s.raw);}}
 console.log(name,hits.map(x=>'0x'+x.toString(16)));
 if(['spread_calculate','movement_filter'].includes(name)&&hits.length===1){const call=hits[0]+8;console.log(name+' target','0x'+(call+5+b.readInt32LE(raw(call)+1)).toString(16));}
 if(hits.length===1&&disp!==null){const rva=hits[0],slot=rva+disp+4+b.readInt32LE(raw(rva)+disp)+offset;const target=Number(b.readBigUInt64LE(raw(slot))-imageBase);console.log('slot','0x'+slot.toString(16),'target','0x'+target.toString(16));}
}
