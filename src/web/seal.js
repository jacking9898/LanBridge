'use strict';
// LB1 content envelopes. Keep byte encodings in sync with desktop/seal.rs.
const seal = (() => {
 const fileLimit=16*1024**3;
 const enc = new TextEncoder();
 const decode = new TextDecoder('utf-8', {fatal:true,ignoreBOM:true});
 const curve = {name:'ECDH', namedCurve:'P-256'};
 const random = n => crypto.getRandomValues(new Uint8Array(n));
 const b64 = raw => btoa(String.fromCharCode(...new Uint8Array(raw)));
 const url64 = raw => b64(raw).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
 const bytes = text => Uint8Array.from(atob(text), c=>c.charCodeAt(0));
 const aes = data => crypto.subtle.importKey('raw',data,'AES-GCM',false,['encrypt','decrypt']);
 const params = (iv,info) => ({name:'AES-GCM',iv,additionalData:enc.encode(info),tagLength:128});
 let identity = null;
 let cache = new Map();
 function clear(){identity=null;cache.clear()}
 async function join(){
  clear();
  if(!crypto.subtle)throw new Error('需要支持 Web Crypto 的安全浏览器');
  const pair=await crypto.subtle.generateKey(curve,false,['deriveBits']);
  const pub=b64(await crypto.subtle.exportKey('raw',pair.publicKey));
  identity={pub,secret:pair.privateKey};
  return pub;
 }
 // Only the authenticated loopback management page shares the desktop host key.
 async function local(s){
  const res=await fetch('/api/local-key',{method:'POST',headers:{'X-Generation':s.generation,'X-Session':key}});
  if(!res.ok)throw new Error('主机密钥已失效');
  const raw=new Uint8Array(await res.arrayBuffer()),pub=bytes(s.hostKey);
  try{
   const jwk={kty:'EC',crv:'P-256',x:url64(pub.slice(1,33)),y:url64(pub.slice(33)),d:url64(raw)};
   const secret=await crypto.subtle.importKey('jwk',jwk,curve,false,['deriveBits']);
   return {pub:s.hostKey,secret,generation:s.generation};
  }finally{raw.fill(0)}
 }
 function context(s,env){
  return ['LB1',s,env.id,env.from,env.kind,env.size,Object.keys(env.keys).sort().join(',')].join('|');
 }
 async function wrapKey(me,other,id,info){
  const publicKey=await crypto.subtle.importKey('raw',bytes(other),curve,false,[]);
  const bits=await crypto.subtle.deriveBits({name:'ECDH',public:publicKey},me.secret,256);
  const shared=await crypto.subtle.importKey('raw',bits,'HKDF',false,['deriveKey']);
  new Uint8Array(bits).fill(0);
  return crypto.subtle.deriveKey({name:'HKDF',hash:'SHA-256',salt:enc.encode(id),info:enc.encode(info)},
   shared,{name:'AES-GCM',length:256},false,['encrypt','decrypt']);
 }
 function block(content,index,data,encrypt){
  const iv=new Uint8Array(12);
  new DataView(iv.buffer).setUint32(8,index);
  return crypto.subtle[encrypt?'encrypt':'decrypt'](params(iv,content.context),content.key,data);
 }
 function safeName(name){
  return name.trim()&&Array.from(name).length<=240&&
   !/[\\/:*?"<>|\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/u.test(name)&&
   !/[. ]$/.test(name)&&!/^(?:com\d?|lpt\d?|con|prn|aux|nul)$/i.test(name.split('.')[0].trimEnd());
 }
 async function create(task,kind,size,label){
  if(kind==='file'&&!safeName(label))throw new Error('请修改文件名后重试');
  const me=identity;
  if(!me||!task.targets.length||task.gen!==me.generation)throw new Error('请重新选择收件人');
  const id=Array.from(random(32),b=>b.toString(16).padStart(2,'0')).join('');
  const keys=Object.fromEntries([...task.targets,me.pub].map(k=>[k,'']));
  const env={id,from:me.pub,keys,size,kind};
  const ctx=context(task.gen,env),raw=random(32);
  try{
   const content={context:ctx,key:await aes(raw)};
   for(const pub of Object.keys(keys)){
    const info=ctx+'|'+pub,iv=random(12);
    const kek=await wrapKey(me,pub,id,info);
    const wrapped=await crypto.subtle.encrypt(params(iv,info),kek,raw);
    keys[pub]=b64([...iv,...new Uint8Array(wrapped)]);
   }
   env.meta=b64(await block(content,0,enc.encode(label),true));
   return {env,content};
  }finally{raw.fill(0)}
 }
 async function open(me,env){
  if(!['file','text'].includes(env.kind)||!Number.isSafeInteger(env.size)||env.size<0||
     env.size>(env.kind==='text'?16384:fileLimit)||!/^[0-9a-f]{64}$/i.test(env.id))throw new Error('无效的加密内容');
  const ctx=context(me.generation,env),info=ctx+'|'+me.pub;
  const wrapped=bytes(env.keys[me.pub]);
  const kek=await wrapKey(me,env.from,env.id,info);
  const raw=new Uint8Array(await crypto.subtle.decrypt(params(wrapped.slice(0,12),info),kek,wrapped.slice(12)));
  try{
   const content={context:ctx,key:await aes(raw)};
   const label=decode.decode(await block(content,0,bytes(env.meta),false));
   if(env.kind==='file'&&!safeName(label))throw new Error('文件名无效');
   return {content,label};
  }finally{raw.fill(0)}
 }
 async function unlock(s,rid){
  if(s.waiting)return;
  if(s.seal!==1||s.partSize!==4194304)throw new Error('请升级主机');
  if(!s.connected){clear();return}
  let me=identity;
  if(host&&me?.generation!==s.generation)me=await local(s);
  if(!me||me.pub!==s.ownKey||(me.generation&&me.generation!==s.generation))throw new Error('请重新配对');
  me.generation=s.generation;
  const next=new Map();
  s.recipients=s.devices.filter(d=>!d.mine);
  if(!host)s.recipients.unshift({key:s.hostKey,name:s.hostName||'主机'});
  for(const group of ['items','incoming']){
   const verified=[];
   for(const item of s[group]){
    try{
     const env=item.seal;
     if(env.from!==me.pub&&!s.recipients.some(d=>d.key===env.from))continue;
     const encoded=JSON.stringify(env);
     const record=cache.get(encoded)||await open(me,env);
     next.set(encoded,record);
     item.mine=env.from===me.pub;
     item.size=env.size;item.content=record.content;
     if(env.kind==='text'){item.text=record.label;item.name='文字'}
     else{item.name=record.label;delete item.text;}
     verified.push(item);
    }catch{ /* Reject corrupt items independently of healthy transfers. */ }
   }
   s[group]=verified;
  }
  if(!stopped&&rid===revision){cache=next;identity=me}
 }
 return {clear,join,create,block,unlock,b64,fileLimit};
})();
