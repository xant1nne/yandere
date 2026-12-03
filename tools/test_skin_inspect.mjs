// Architecture regression; actual geometry/render/cache tests live in Rust
// and render/examples/weapon_scene.rs, using a real D3D11 device.
import {readFileSync, existsSync} from 'node:fs';
import {strict as assert} from 'node:assert';
const read=p=>readFileSync(new URL('../'+p,import.meta.url),'utf8');
const request=read('src/render/src/inspect/skin_inspect.rs'),hooks=read('src/render/src/backend/hooks.rs'),dx=read('src/render/src/backend/dx11.rs'),scene=read('src/render/src/model/inspect.rs');
assert(!/MapItemPreviewPanel|run_script|Panorama::|\$\.Schedule/.test(request+scene),'owned inspect must not create an engine scene');
assert(!/capture_inspect|inspect_capture/.test(dx+hooks),'inspect must not copy the game backbuffer');
const compact=hooks.replace(/\s+/g,'');
assert(compact.indexOf('menu.frame(')>=0&&compact.indexOf('menu.frame(')<compact.indexOf('renderer.render_weapon('),'menu closure must be applied before drawing inspect');
assert(scene.includes('ClearDepthStencilView')&&scene.includes('DrawIndexed'),'preview must draw real indexed geometry');
assert(/self\.last\s*==\s*Some\(cache\)/.test(scene),'static scene should reuse its rendered texture');
const ui=read('src/config/src/ui_state.rs');
const modelManifest=new URL('../src/resources/assets/weapon_models.manifest.json',import.meta.url);
const finishManifest=new URL('../src/resources/assets/weapon_finishes.manifest.json',import.meta.url);
if(existsSync(modelManifest)&&existsSync(finishManifest)) {
 const imported=JSON.parse(readFileSync(modelManifest,'utf8'));
 const finishes=JSON.parse(readFileSync(finishManifest,'utf8'));
 const catalog=[...ui.matchAll(/SkinItem\s*\{\s*def_index:\s*(\d+),[^}]*?category:\s*([012]),[^}]*\}/g)];
 assert(catalog.length>0,'skin catalog extraction must not silently match zero entries');
 const missing=[];
 for(const match of catalog)for(const legacy of [false,true])if(!imported.some(m=>m.definition===+match[1]&&m.legacy===legacy))missing.push(`${match[1]} / legacy=${legacy}`);
 assert.equal(missing.length,0,`Missing model variants (${missing.length}): ${missing.join(', ')}`);
 assert(finishes.some(k=>k.id===279),'AWP Asiimov finish must be imported');
 console.log(`Asset manifests passed: ${imported.length} models, ${finishes.length} finishes`);
} else {
 console.log('SKIP asset manifest checks: optional local packs have not been imported');
}
console.log('Owned DX11 inspect architecture checks passed');
