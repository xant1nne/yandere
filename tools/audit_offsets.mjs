// Config: read-only local PE audit. Does not launch, attach to, or mutate CS2.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
const root=path.resolve(import.meta.dirname,'..');
const game=process.argv[2]??'C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game';
const output=process.argv[3]??path.join(root,'target/offset-audit.json');
const moduleNames=['client.dll','engine2.dll','inputsystem.dll','scenesystem.dll','materialsystem2.dll','particles.dll','resourcesystem.dll','filesystem_stdio.dll','tier0.dll'];
const patterns=fs.readFileSync(path.join(root,'src/config/src/signatures/patterns.rs'),'utf8');
const offsets=fs.readFileSync(path.join(root,'src/config/src/signatures/offsets.rs'),'utf8');
const literalOffsets=Object.fromEntries([...offsets.matchAll(/pub const (\w+):\s*(?:usize|u32)\s*=\s*(0x[\dA-Fa-f_]+|\d[\d_]*);/g)].map(m=>[m[1],Number(m[2].replaceAll('_',''))]));
function load(name){
  const file=path.join(game,name==='client.dll'?'csgo/bin/win64':'bin/win64',name);
  if(!fs.existsSync(file))return null;
  const bytes=fs.readFileSync(file);const nt=bytes.readUInt32LE(60),op=nt+24,table=op+bytes.readUInt16LE(nt+20);const sections=[];
  if(bytes.toString('ascii',nt,nt+4)!=='PE\0\0')throw new Error(`Invalid PE: ${file}`);
  for(let i=0;i<bytes.readUInt16LE(nt+6);i++){const at=table+i*40;sections.push({rva:bytes.readUInt32LE(at+12),raw:bytes.readUInt32LE(at+20),size:bytes.readUInt32LE(at+16)});}
  return {name,file,bytes,sections,imageBase:bytes.readBigUInt64LE(op+24),imageSize:bytes.readUInt32LE(op+56),sha256:crypto.createHash('sha256').update(bytes).digest('hex'),raw(rva){const s=sections.find(s=>rva>=s.rva&&rva<s.rva+s.size);return s?s.raw+rva-s.rva:null;}};
}
const modules=moduleNames.map(load).filter(Boolean);
function scan(module,text){
  const tokens=text.trim().split(/\s+/).map(t=>t==='?'||t==='??'?null:parseInt(t,16));
  let best=[],anchorOffset=0;
  for(let i=0;i<tokens.length;){if(tokens[i]===null){i++;continue;}let end=i;while(end<tokens.length&&tokens[end]!==null)end++;if(end-i>best.length){best=tokens.slice(i,end);anchorOffset=i;}i=end;}
  if(!best.length)return[];const anchor=Buffer.from(best),hits=[];
  for(const section of module.sections){let at=section.raw;const end=at+section.size;
    while((at=module.bytes.indexOf(anchor,at))>=0&&at<end){const start=at-anchorOffset;at++;
      if(start<section.raw||start+tokens.length>end)continue;
      if(tokens.every((v,i)=>v===null||module.bytes[start+i]===v)){hits.push(section.rva+start-section.raw);if(hits.length>=32)return hits;}
    }
  }return hits;
}
const signatures=[];
const expectedModules={SIG_INPUT_SYSTEM_SVC:'inputsystem.dll',SIG_RESOURCE_PRECACHE:'resourcesystem.dll',SIG_PARTICLE_INIT_PATH:'client.dll',SIG_CREATE_MATERIAL:'materialsystem2.dll',SIG_LOAD_KV3_CALL:'tier0.dll',SIG_UPDATE_LIGHT_OBJECT:'scenesystem.dll',SIG_DRAW_SCENE_OBJECT_ARRAY:'scenesystem.dll',SIG_DRAW_SKYBOX_ARRAY:'scenesystem.dll',SIG_FS_CLOSE_SITE:'filesystem_stdio.dll',SIG_FS_SERVICE_READ_SITE:'filesystem_stdio.dll'};
for(const m of patterns.matchAll(/pub const (SIG_\w+):\s*&str\s*=\s*"([\dA-Fa-f?\s]+)";/g)){
  const found=modules.flatMap(module=>scan(module,m[2]).map(rva=>({module:module.name,rva})));
  const expectedModule=expectedModules[m[1]]??'client.dll';
  const scoped=found.filter(hit=>hit.module===expectedModule);
  signatures.push({name:m[1],expectedModule,status:scoped.length===1?'unique':scoped.length===0?'missing':'ambiguous',matches:found,scopedMatches:scoped});
}
const globals=[];
for(const [signature,offsetName,disp]of [['SIG_ENTITY_LIST','DW_ENTITY_LIST',3],['SIG_VIEW_MATRIX','DW_VIEW_MATRIX',3],['SIG_LOCAL_PLAYER_PAWN','DW_LOCAL_PLAYER_PAWN',3],['SIG_CSGO_INPUT','DW_CSGO_INPUT',3],['SIG_GET_VIEW_ANGLES','DW_VIEW_ANGLES',10],['SIG_INPUT_SYSTEM_SVC','DW_INPUT_SYSTEM',3]]){
  const matches=signatures.find(s=>s.name===signature)?.matches??[];
  const match=matches.find(m=>m.module===(offsetName==='DW_INPUT_SYSTEM'?'inputsystem.dll':'client.dll'));
  if(!match){globals.push({name:offsetName,status:'unresolved'});continue;}
  const module=modules.find(m=>m.name===match.module),raw=module.raw(match.rva);
  const actual=match.rva+disp+4+module.bytes.readInt32LE(raw+disp);
  const direct=['DW_VIEW_MATRIX','DW_CSGO_INPUT','DW_INPUT_SYSTEM'].includes(offsetName);
  globals.push({name:offsetName,expected:literalOffsets[offsetName],candidate:actual,status:direct?(literalOffsets[offsetName]===actual?'match':'mismatch'):'requires live object/binding verification; this is not a canonical direct-global locator'});
}
const engine=modules.find(m=>m.name==='engine2.dll');
const buildRaw=engine?.raw(literalOffsets.ENGINE_BUILD_NUMBER);
const buildValue=buildRaw==null?null:engine.bytes.readUInt32LE(buildRaw);
const build=buildValue===0xffffffff||buildValue===0?null:buildValue;
const schemaNames={PAWN_HEALTH:'m_iHealth',PAWN_LIFE_STATE:'m_lifeState',PAWN_TEAM:'m_iTeamNum',PAWN_FLAGS:'m_fFlags',PAWN_VELOCITY:'m_vecVelocity',PAWN_ABS_VELOCITY:'m_vecAbsVelocity',PAWN_MOVE_TYPE:'m_MoveType',PAWN_COLLISION:'m_pCollision',COLLISION_MINS:'m_vecMins',COLLISION_MAXS:'m_vecMaxs',PAWN_VIEW_OFFSET:'m_vecViewOffset',PAWN_ARMOR:'m_ArmorValue',PAWN_SCOPED:'m_bIsScoped',PAWN_SHOTS_FIRED:'m_iShotsFired',PAWN_ABS_ORIGIN:'m_vecAbsOrigin',PAWN_SCENE_NODE:'m_pGameSceneNode',PAWN_WEAPON_SERVICES:'m_pWeaponServices',WEAPON_SERVICE_ACTIVE:'m_hActiveWeapon',PAWN_ITEM_SERVICES:'m_pItemServices',ITEM_SERVICES_DEFUSER:'m_bHasDefuser',ITEM_SERVICES_HELMET:'m_bHasHelmet',CONTROLLER_MONEY_SERVICES:'m_pInGameMoneyServices',MONEY_ACCOUNT:'m_iAccount',WEAPON_CLIP1:'m_iClip1',ECON_ATTRIBUTES_INITIALIZED:'m_bAttributesInitialized',ECON_OWNER_XUID:'m_OriginalOwnerXuidLow',ECON_FALLBACK_PAINT:'m_nFallbackPaintKit',ECON_FALLBACK_SEED:'m_nFallbackSeed',ECON_FALLBACK_WEAR:'m_flFallbackWear',ECON_FALLBACK_STATTRAK:'m_nFallbackStatTrak',ITEM_RESTORE_MATERIAL:'m_bRestoreCustomMaterialAfterPrecache',ITEM_DEFINITION:'m_iItemDefinitionIndex',ITEM_QUALITY:'m_iEntityQuality',ITEM_ID_HIGH:'m_iItemIDHigh',ITEM_ID_LOW:'m_iItemIDLow',ITEM_INITIALIZED:'m_bInitialized',ITEM_CUSTOM_NAME:'m_szCustomName',PAWN_ECON_GLOVES:'m_EconGloves',PAWN_REAPPLY_GLOVES:'m_bNeedToReApplyGloves',PAWN_HUD_ARMS:'m_hHudModelArms',ENTITY_IDENTITY:'m_pEntity',IDENTITY_FLAGS:'m_flags',ENTITY_OWNER_HANDLE:'m_hOwnerEntity',ENTITY_SUBCLASS:'m_nSubclassID',SCENE_CHILD:'m_pChild',SCENE_SIBLING:'m_pNextSibling',SCENE_OWNER:'m_pOwner',MODEL_STATE_NAME:'m_ModelName',MODEL_STATE_MESH_MASK:'m_MeshGroupMask',VDATA_MAX_CLIP1:'m_iMaxClip1',VDATA_WEAPON_NAME:'m_szName',SCENE_NODE_MODEL_STATE:'m_modelState',CONTROLLER_PLAYER_NAME:'m_sSanitizedPlayerName',CONTROLLER_PING:'m_iPing',PAWN_CONTROLLER_HANDLE:'m_hController',INFERNO_FIRE_POSITIONS:'m_firePositions',INFERNO_FIRE_COUNT:'m_fireCount',INFERNO_LIFETIME:'m_nFireLifetime'};
function descriptorOffsets(module,name){
  const candidates=new Set();const text=Buffer.from(name+'\0');let at=-1;
  while((at=module.bytes.indexOf(text,at+1))>=0){
    const section=module.sections.find(s=>at>=s.raw&&at<s.raw+s.size);if(!section)continue;
    const pointer=Buffer.alloc(8);pointer.writeBigUInt64LE(module.imageBase+BigInt(section.rva+at-section.raw));
    let reference=-1;
    while((reference=module.bytes.indexOf(pointer,reference+1))>=0){
      if(reference+24>module.bytes.length)continue;
      const field=module.bytes.readUInt32LE(reference+16),metadataCount=module.bytes.readInt32LE(reference+20);
      if(field<0x100000&&metadataCount>=0&&metadataCount<=64)candidates.add(field);
    }
  }return [...candidates];
}
const client=modules.find(m=>m.name==='client.dll');
const schema=client?Object.entries(schemaNames).filter(([name])=>literalOffsets[name]!=null).map(([name,field])=>{const candidates=descriptorOffsets(client,field);return{name,field,expected:literalOffsets[name],candidates,status:candidates.includes(literalOffsets[name])?'matching offline descriptor candidate; class ownership not validated':'unresolved; do not replace without class/schema proof'};}):[];
const checked=new Set(globals.map(g=>g.name));checked.add('ENGINE_BUILD_NUMBER');checked.add('EXPECTED_BUILD_NUMBER');
const unverified=Object.entries(literalOffsets).filter(([name])=>!checked.has(name)).map(([name,value])=>({name,value,status:'requires matching schema dump or ABI disassembly; not validated by a byte-pattern match'}));
const report={build,buildSource:build===null?'initialized at runtime; not available in disk image':'disk global',expectedBuild:literalOffsets.EXPECTED_BUILD_NUMBER,buildMatches:build===null?null:build===literalOffsets.EXPECTED_BUILD_NUMBER,modules:modules.map(({name,file,sha256,imageSize})=>({name,file,sha256,imageSize})),globals,signatures,schema,unverified,limits:['Signature uniqueness is not ABI verification.','Schema candidate matches do not establish class ownership.','Schema fields, bone stride and command protobuf layouts require a matching dump.','No game process was started or modified.']};
fs.mkdirSync(path.dirname(output),{recursive:true});fs.writeFileSync(output,JSON.stringify(report,null,2));
console.log(JSON.stringify({build,expectedBuild:report.expectedBuild,globals,signatures:{unique:signatures.filter(s=>s.status==='unique').length,missing:signatures.filter(s=>s.status==='missing').map(s=>s.name),ambiguous:signatures.filter(s=>s.status==='ambiguous').map(s=>s.name)},unverified:unverified.length,report:output},null,2));
