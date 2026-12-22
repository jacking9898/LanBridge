// Reuse the isolated DOM harness without loading the application or starting a server.
const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict'),{test}=require('node:test');
const path=require('node:path');
const harness=fs.readFileSync(path.join(__dirname,'mobile-save.cjs'),'utf8');
const scope=vm.createContext({require,__dirname,Blob,File});
vm.runInContext(harness.slice(0,harness.indexOf("test('device routing"))+';globalThis.setupSave=setup;',scope);
const setup=scope.setupSave;
const button=(d,label)=>d.children.find(n=>n.textContent===label);
test('three destinations use original media and only explicit user gestures',async()=>{
 const s=setup();s.ctx.offerSave(new Blob(['webp'],{type:'image/webp'}),'动画.webp');
 const d=s.body.children[0];assert.ok(button(d,'保存到相册'));assert.ok(button(d,'保存到文件'));assert.ok(button(d,'转发到其他应用'));
 assert.equal(s.navigator.shared,undefined);await button(d,'保存到相册').onclick();assert.equal(s.navigator.shared.files[0].type,'image/webp');
 button(d,'保存到文件').onclick();assert.equal(s.downloads[0].download,'动画.webp');
});
test('PNG conversion needs explicit consent then a second gesture, keeps original',async()=>{
 const s=setup();s.ctx.offerSave(new Blob(['webp'],{type:'image/webp'}),'动画.webp');const d=s.body.children[0];
 const convert=button(d,'相册不支持 WebP？转为 PNG（静态）');assert.ok(convert);
 await convert.onclick();assert.equal(s.navigator.shared,undefined);assert.equal(convert.textContent,'继续保存 PNG 到相册');
 await convert.onclick();assert.equal(s.navigator.shared.files[0].name,'动画.png');assert.equal(s.navigator.shared.files[0].type,'image/png');
 await button(d,'转发到其他应用').onclick();assert.equal(s.navigator.shared.files[0].name,'动画.webp');
 button(d,'保存到文件').onclick();assert.equal(s.downloads[0].download,'动画.webp');
 button(d,'保存 PNG 到文件').onclick();assert.equal(s.downloads[1].download,'动画.png');
 d.close();assert.equal(s.revoked.length,3);assert.equal(new Set(s.revoked).size,3);
});
test('decode failure allows retry and original download',async()=>{
 const s=setup();vm.runInContext("const create=document.createElement;document.createElement=tag=>tag==='img'?{src:'',decode:async()=>{throw new Error('bad image')}}:create(tag)",s.ctx);
 s.ctx.offerSave(new Blob(['bad'],{type:'image/webp'}),'bad.webp');const d=s.body.children[0];
 await button(d,'相册不支持 WebP？转为 PNG（静态）').onclick();assert.ok(button(d,'重试转换 PNG（静态）'));
 button(d,'保存到文件').onclick();assert.equal(s.downloads[0].download,'bad.webp');assert.equal(s.revoked.length,1);
});
test('closing during conversion discards late results and releases temporary URLs',async()=>{
 const s=setup();let resolve; s.ctx.albumPng=()=>new Promise(r=>resolve=r);
 s.ctx.offerSave(new Blob(['webp'],{type:'image/webp'}),'a.webp');const d=s.body.children[0];
 const pending=button(d,'相册不支持 WebP？转为 PNG（静态）').onclick();d.close();
 resolve(new File(['png'],'a.png',{type:'image/png'}));await pending;assert.equal(button(d,'保存 PNG 到文件'),undefined);assert.deepEqual(Array.from(s.revoked),['blob:0']);
});
test('no file sharing falls back to preview and download, without pretending to forward',()=>{
 const s=setup('iPhone',false);s.ctx.offerSave(new Blob(['jpg'],{type:'image/jpeg'}),'a.jpg');const d=s.body.children[0];
 assert.equal(button(d,'转发到其他应用').disabled,true);button(d,'保存到相册').onclick();assert.equal(d.children.find(n=>n.tagName==='img').hidden,false);
 assert.equal(s.downloads.length,0);button(d,'保存到文件').onclick();assert.equal(s.downloads.length,1);
});
