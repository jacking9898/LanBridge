// Windows: node tests/identity.cjs <1.3.4 exe> [1.2.5 exe] [1.3.2 exe]. All state is disposable and loopback-only.
const {spawn}=require('node:child_process'),path=require('node:path'),assert=require('node:assert/strict');
const fs=require('node:fs'),https=require('node:https'),crypto=require('node:crypto'),os=require('node:os');
const exe=path.resolve(process.argv[2]),old=process.argv[3]&&path.resolve(process.argv[3]);
const tmp=fs.mkdtempSync(path.join(os.tmpdir(),'lanbridge-test-'));
const one='127.0.0.1',two='127.0.0.2';
async function run(file,fn){
 const p=spawn(file,['--loopback','--no-browser'],{windowsHide:true,env:{...process.env,TEMP:tmp,TMP:tmp,TMPDIR:tmp}});
 const exited=new Promise(resolve=>p.on('exit',resolve));
 try{
  const m=await new Promise((ok,bad)=>{
   let stdout='';p.stdout.on('data',chunk=>{
    stdout+=chunk;
    const match=stdout.match(/(http:\/\/127\.0\.0\.1:\d+)\/#([A-F0-9]{64})/);
    if(match)ok(match);
   });
   p.once('error',bad);p.once('exit',()=>bad(Error('unexpected exit')));
   setTimeout(()=>bad(Error('startup timeout')),15000).unref();
  });
  async function api(op,ip=one) {
   const r=await fetch(m[1]+'/api/'+op,{method:'POST',headers:{Origin:m[1],'X-Session':m[2],'X-Value':ip}});
   if(!r.ok)throw Error(op+' '+await r.text());
   if(op==='state'||op==='networks')return r.json();
  }
  await fn(api);await api('quit');await exited;
 }finally{if(p.exitCode===null)p.kill()}
}
async function enroll(api,ip=one){
 await api('certificate',ip);
 const {enrollment}=await api('state');
 const xml=await (await fetch(enrollment.url+'LanBridge.mobileconfig')).text();
 const ca=new crypto.X509Certificate(Buffer.from(xml.match(/<data>([^<]+)<\/data>/)[1],'base64'));
 assert.equal(ca.fingerprint256.replaceAll(':',''),enrollment.fingerprint);
 return ca.toString();
}
async function verify(api,op,ip,ca,other){
 await api(op,ip);
 const {address}=await api('state');assert.equal(new URL(address).hostname,ip);
 function check(root){
  return new Promise((ok,bad)=>{
   https.get(address,{ca:root,rejectUnauthorized:true,agent:false,timeout:5000},r=>{
    assert.ok(r.socket.authorized);
    assert.equal(r.statusCode,200);
    const peer=r.socket.getPeerCertificate();assert.equal(peer.subjectaltname,'IP Address:'+ip);
    r.resume();ok(peer.fingerprint256)
   }).on('error',bad).on('timeout',function(){this.destroy(Error('TLS timeout'))});
  });
 }
 const fingerprint=await check(ca);
 if(other)await assert.rejects(check(other),/certificate|issuer/i);
 await api('off');
 return fingerprint;
}
(async()=>{
 let legacy,root,oldBytes;
 const previous=process.argv[4]&&path.resolve(process.argv[4]);
 const file='host-authority-v1.bin';
 const prior=path.join(tmp,'LanBridge','identity',file);
 const stable=path.join(tmp,'.lanbridge','identity',file);
 const oldFile=path.join(tmp,"LanBridge","identity",one+".identity");
 if(old)await run(old,async api=>{
  legacy=await enroll(api);
  await verify(api,'on',one,legacy);
  oldBytes=fs.readFileSync(oldFile);
 });
 if(previous){
  // Simulate two launch contexts that see different AppData stores.
  let first;
  await run(previous,async api=>{first=await enroll(api)});
  const original=fs.readFileSync(prior);
  assert.ok(!fs.existsSync(stable));
  await run(exe,async api=>{await verify(api,'on',one,first)});
  assert.deepEqual(fs.readFileSync(prior),original);
  const saved=fs.readFileSync(stable);
  fs.renameSync(prior,prior+'.first');
  let second;
  await run(previous,async api=>{second=await enroll(api)});
  assert.notEqual(second,first);
  await run(exe,async api=>{
   assert.equal(await enroll(api),first);
   await verify(api,'trust',one,first,second);
  });
  assert.deepEqual(fs.readFileSync(stable),saved);
  const damaged=Buffer.from('invalid test identity');
  fs.writeFileSync(stable,damaged);
  await run(exe,async api=>{await assert.rejects(api('on'),/^Error: on /)});
  assert.deepEqual(fs.readFileSync(stable),damaged);
  fs.writeFileSync(stable,saved);
  console.log('PASS migration from 1.3.2, original preserved, alternate legacy CA ignored, damaged identity rejected');
 }
 await run(exe,async api=>{
  root=await enroll(api);
  await verify(api,'on',one,root,legacy);
  assert.equal(await enroll(api),root);
  await verify(api,'trust',one,root,legacy);
 });
 await run(exe,async api=>{
  await verify(api,'on',two,root,legacy);
  await verify(api,'on',one,root,legacy);
  if(old)assert.deepEqual(fs.readFileSync(oldFile),oldBytes);
  assert.equal(await enroll(api,two),root);
  console.log('PASS strict TLS across restart and two IPs, same root, old identity untouched and superseded, unrelated roots rejected');
 });
})().catch(e=>{console.error(e.message);process.exitCode=1});
