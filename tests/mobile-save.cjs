const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),vm=require('node:vm');
const source=fs.readFileSync(require('node:path').join(__dirname,'../src/web/app.js'),'utf8');
function setup(platform='iPhone',share=true){
 const urls=[],revoked=[],downloads=[],events={};
 class Element{
  constructor(tag){this.tagName=tag;this.children=[];this.textContent='';}
  append(...nodes){this.children.push(...nodes)}
  setAttribute(){}
  removeAttribute(){}
  insertBefore(node,before){this.children=this.children.filter(n=>n!==node);this.children.splice(this.children.indexOf(before),0,node)}
  async decode(){this.naturalWidth=320;this.naturalHeight=240}
  getContext(){return {drawImage(){}}}
  toBlob(callback){callback(new Blob(['png'],{type:'image/png'}))}
  remove(){this.removed=true}
  click(){downloads.push(this)}
  showModal(){this.open=true}
  close(){this.open=false;this.onclose?.()}
 }
 const body=new Element('body'),navigator={};
 if(share){navigator.canShare=()=>true;navigator.share=async data=>{navigator.shared=data}}
 const ctx=vm.createContext({Blob,File,navigator,document:{body,createElement:t=>new Element(t)},
  URL:{createObjectURL:()=>{const url='blob:'+urls.length;urls.push(url);return url},revokeObjectURL:u=>revoked.push(u)},
  window:{addEventListener:(name,fn)=>events[name]=fn},deviceType:()=>platform,make:(tag,cls,text)=>Object.assign(new Element(tag),{className:cls,textContent:text||''})});
 vm.runInContext(source.slice(source.indexOf('function mobileSave()'),source.indexOf('// Preserve a partially received ciphertext')),ctx);
 return {ctx,body,navigator,revoked,downloads,events};
}
test('device routing and inert MIME allowlist',()=>{
 for(const device of ['iPhone','iPad','Android','AndroidTablet','Mac','Windows']){
  const {ctx}=setup(device);assert.equal(ctx.mobileSave(),!['Mac','Windows'].includes(device));
 }
 const {ctx}=setup();assert.equal(ctx.saveMime('照片.JPG'),'image/jpeg');assert.equal(ctx.saveMime('clip.MOV'),'video/quicktime');
 for(const name of ['a.svg','a.html','a.pdf','unknown','a.constructor','a.__proto__'])assert.equal(ctx.saveMime(name),'application/octet-stream');
});
test('share occurs on explicit click and preserves filename and MIME',async()=>{
 const s=setup();s.ctx.offerSave(new Blob(['photo'],{type:'image/jpeg'}),'照片.jpg');
 assert.equal(s.navigator.shared,undefined);
 const dialog=s.body.children[0],share=dialog.children.find(n=>n.textContent==='转发到其他应用');
 await share.onclick();assert.equal(s.navigator.shared.files[0].name,'照片.jpg');assert.equal(s.navigator.shared.files[0].type,'image/jpeg');assert.equal(share.disabled,false);
 dialog.close();assert.deepEqual(s.revoked,['blob:0']);
});
test('unsupported share retains download and no active-content preview',()=>{
 const s=setup('Android',false);s.ctx.offerSave(new Blob(['data'],{type:'application/octet-stream'}),'report.html');
 const dialog=s.body.children[0];assert.equal(dialog.children.some(n=>n.textContent==='保存到相册'||n.tagName==='img'),false);
 dialog.children.find(n=>n.textContent==='保存到文件').onclick();assert.equal(s.downloads[0].download,'report.html');assert.equal(s.revoked.length,0);
 s.events.pagehide();assert.deepEqual(s.revoked,['blob:0']);
});
test('cancel and share failure keep retry and download available',async()=>{
 const s=setup();s.ctx.offerSave(new Blob(['video'],{type:'video/mp4'}),'clip.mp4');
 const dialog=s.body.children[0],share=dialog.children.find(n=>n.textContent==='转发到其他应用');
 for(const name of ['AbortError','NotAllowedError']){s.navigator.share=async()=>{throw Object.assign(new Error(),{name})};await share.onclick();assert.equal(share.disabled,false)}
 assert.ok(dialog.children.find(n=>n.textContent==='保存到文件'));assert.ok(dialog.children.find(n=>n.tagName==='video').controls);
 s.ctx.offerSave(new Blob(['next']),'next.zip');assert.equal(dialog.removed,true);assert.deepEqual(s.revoked,['blob:0']);
});
