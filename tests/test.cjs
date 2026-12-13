const {chromium}=require('playwright-core'),{spawn}=require('child_process'),path=require('path'),fs=require('fs'),assert=require('assert/strict'),https=require('https');
const mac=process.platform==='darwin';
const exe=path.resolve(process.argv[2]||(mac?'../LanBridge.app/Contents/MacOS/LanBridge':'../LanBridge.exe'));
const data=path.resolve('tmp');fs.mkdirSync(data,{recursive:true});
const tray=process.argv.includes('--tray')&&!mac;
if(tray){
 const fd=fs.openSync(exe,'r'),pe=Buffer.alloc(4096);
 fs.readSync(fd,pe);fs.closeSync(fd);
 const pos=pe.readUInt32LE(0x3c);
 assert.equal(pe.readUInt32LE(pos),0x4550);
 assert.equal(pe.readUInt16LE(pos+24+68),2,'Expected Windows GUI subsystem');
 console.log('PASS Windows GUI subsystem');
}
const proc=spawn(exe,['--loopback','--no-browser',...(tray?['--tray']:[])],{env:{...process.env,TEMP:data,TMP:data,TMPDIR:data},windowsHide:!tray});
let stdout='',browser,admin,phone;
const ready=new Promise((resolve,reject)=>{
 proc.stdout.on('data',buf=>{stdout+=buf;const u=stdout.match(/http:\/\/127\.0\.0\.1:\d+\/#[A-F0-9]{64}/);if(u)resolve(u[0])});
 proc.stderr.on('data',b=>console.log(b.toString().slice(0,800)));
 proc.on('exit',code=>reject(Error('process exited '+code)));
 setTimeout(()=>reject(Error('server timeout')),15000).unref();
});
const delay=ms=>new Promise(r=>setTimeout(r,ms));
async function shot(page,id){await page.screenshot({path:'./'+id+'.png',fullPage:true})}
function probe(base,op,token='',origin=base){
 return new Promise((resolve,reject)=>{
 const r=https.request(base+'/api/'+op,{rejectUnauthorized:false,method:'POST',headers:{Origin:origin,'X-Session':token}},res=>{res.resume();resolve(res.statusCode)});
 r.on('error',reject);r.end()})
}
async function assertDownload(page,filename,body){
 const [download]=await Promise.all([page.waitForEvent('download'),page.getByText('下载',{exact:true}).first().click()]);
 assert.equal(download.suggestedFilename(),filename);assert.deepEqual(fs.readFileSync(await download.path()),body)
}
async function main(){
 const url=await ready;
 const chrome=mac?'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome':'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
 browser=await chromium.launch({executablePath:chrome,headless:true,args:['--disable-background-networking','--no-first-run','--disable-sync']});
 const newTab=async (mobile,userAgent)=>{
  const page=await browser.newPage({ignoreHTTPSErrors:true,acceptDownloads:true,userAgent,viewport:mobile?{width:390,height:844}:{width:1350,height:860},isMobile:mobile,hasTouch:mobile});
  page.setDefaultTimeout(8000);
  page.on('pageerror',e=>console.log('pageerror',e.message));
  page.on('console',m=>{if(m.type()==='warning'||m.type()==='error')console.log(m.type(),m.text().slice(0,120))});
  page.on('response',res=>{if(res.status()>=400)console.log('response',new URL(res.url()).pathname,res.status())});
  return page
 };
 admin=await newTab(false);
 await admin.goto(url);await admin.waitForSelector('#on');
 for(const width of [320,768,1024,1440]){
  await admin.setViewportSize({width,height:860});
  assert.ok(await admin.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
 }
 await admin.setViewportSize({width:1350,height:860});
 await shot(admin,'start');
 assert.equal(await admin.locator('#identity,#certChoice').count(),0);
 assert.equal(await admin.locator('#net').count(),1);
 await admin.click('#certificate');await admin.waitForSelector('#caQr');await shot(admin,'certificate');
 const certUrl=await admin.innerText('#caAddr');
 assert.match(certUrl,/^http:\/\/127\.0\.0\.1:\d+\/$/);
 assert.equal(await admin.innerText('#certificate').catch(()=>''),'首次设置 · 安装与信任证书');
 assert.equal(await admin.locator('#trustHelp details').count(),3);
 const safari=await newTab(true,'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile Safari/604.1');
 await safari.goto(certUrl);
 const guide=await safari.locator('body').textContent();
 for(const t of ['已下载描述文件','Profile Downloaded','证书信任设置','Certificate Trust Settings','Download complete','Chrome','8 分钟','完全信任'])assert.ok(guide.includes(t),t);
 await safari.setViewportSize({width:320,height:700});
 assert.equal(await safari.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
 await safari.setViewportSize({width:390,height:844});
 assert.equal(await safari.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
 await shot(safari,'profile');
 const link=safari.getByRole('link',{name:'下载描述文件'});
 assert.equal(await link.getAttribute('href'),'/LanBridge.mobileconfig');
 await admin.getByText(/证书设置页响应 HTTP 200/).waitFor();
 const ios=await newTab(true,'Mozilla/5.0 (iPhone) AppleWebKit/605.1.15 CriOS/142.0 Mobile Safari/604.1');
 await ios.goto(certUrl+'?ignore=1#ignored');
 const direct=certUrl+'LanBridge.mobileconfig';
 assert.equal(await ios.inputValue('#profileUrl'),direct);
 assert.ok(await ios.isVisible('#copyUrl'));
 await ios.setViewportSize({width:320,height:700});
 assert.ok(await ios.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
 await shot(ios,'chrome-setup');
 await ios.evaluate(()=>{
  Object.defineProperty(navigator,'clipboard',{value:undefined});
  document.execCommand=op=>{
   const f=document.activeElement;
   window.copied=f.value.slice(f.selectionStart,f.selectionEnd);
   return op==='copy';
  }
 });
 await ios.click('#copyUrl');
 assert.equal(await ios.evaluate(()=>window.copied),direct);
 await ios.getByText(/已复制。打开 Safari/).waitFor();
 await ios.evaluate(()=>document.execCommand=()=>false);
 await ios.click('#copyUrl');
 await ios.getByText(/请长按上方地址/).waitFor();
 await ios.close();
 console.log('PASS phone Chrome copy target, denied clipboard fallback and single host certificate UI');
 const download=await fetch(new URL(await link.getAttribute('href'),certUrl));
 await admin.getByText(/iPhone 描述文件响应 HTTP 200/).waitFor();
 await safari.close();
 assert.equal(download.status,200);
 assert.equal(download.headers.get('content-type'),'application/x-apple-aspen-config');
 const xml=await download.text();
 assert.equal((xml.match(/<dict>/g)||[]).length,2);
 assert.equal((xml.match(/<data>/g)||[]).length,1);
 assert.match(xml,/<string>com\.apple\.security\.root<\/string>/);
 assert.ok(!xml.includes('com.apple.mdm')&&!xml.includes('com.apple.vpn'));
 const root=new (require('node:crypto').X509Certificate)(Buffer.from(xml.match(/<data>([^<]+)<\/data>/)[1],'base64'));
 assert.ok(root.ca&&root.verify(root.publicKey));
 assert.equal(root.fingerprint256.replaceAll(':',' '),await admin.textContent('#caFp'));
 assert.equal((await fetch(new URL('/api/state',certUrl),{method:'POST'})).status,404);
 const cerUrl=new URL('/LanBridge.cer',certUrl);
 const file=await fetch(cerUrl);
 assert.equal(file.status,200);
 assert.equal(file.headers.get('content-type'),'application/pkix-cert');
 assert.equal(file.headers.get('cache-control'),'no-store');
 assert.deepEqual(Buffer.from(await file.arrayBuffer()),root.raw);
 assert.equal((await fetch(new URL('/LanBridge.pfx',certUrl))).status,404);
 assert.equal((await fetch(new URL('/LanBridge.cer',url))).status,404);
 for(const [id,ua,term] of [['mac','Macintosh; Intel Mac OS X 10_15_7','Secure Sockets Layer'],['windows','Windows NT 10.0; Win64; x64','Trusted Root Certification Authorities']]){
  const desktop=await newTab(false,'Mozilla/5.0 ('+ua+') AppleWebKit/537.36 Chrome/138.0 Safari/537.36');
  await desktop.goto(certUrl);
  assert.ok(await desktop.isVisible('#'+id));
  assert.ok((await desktop.innerText('body')).includes(term));
  assert.equal(await desktop.isVisible('#ios'),false);
  const [dl]=await Promise.all([desktop.waitForEvent('download'),desktop.click('#desktop a')]);
  assert.equal(dl.suggestedFilename(),'LanBridge.cer');
  assert.deepEqual(fs.readFileSync(await dl.path()),root.raw);
  await shot(desktop,'setup-'+id);
  await desktop.setViewportSize({width:320,height:720});
  assert.ok(await desktop.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await desktop.click('button[aria-controls=ios]');
  assert.ok(await desktop.isVisible('#ios'));
  assert.ok(!await desktop.isVisible('#desktop'));
  await desktop.close();
 }
 await admin.getByText(/电脑根证书响应 HTTP 200/).waitFor();
 console.log('PASS macOS and Windows guides, real .cer downloads identical to iOS public root, manual switching');
 assert.equal(await admin.isVisible('#qr'),false);
 await admin.click('#pairedTrust');await admin.waitForSelector('#pin');await shot(admin,'qr');
 assert.equal(await fetch(certUrl).then(r=>r.status).catch(()=>0),0);
 assert.equal(await fetch(cerUrl).then(r=>r.status).catch(()=>0),0);
 const base=await admin.innerText('#addr'),pin=await admin.innerText('#pin');
 const before=await admin.textContent('#fp');
 const fold=async()=>{
  await admin.click('#foldInvite');
  await admin.waitForSelector('#qr',{state:'hidden'});
  assert.equal(await admin.getAttribute('#foldInvite','aria-expanded'),'false');
  for(const id of ['#pin','#addr','#fp'])assert.equal(await admin.textContent(id),'');
  await admin.click('#foldInvite');
  await admin.waitForSelector('#qr');
  assert.equal(await admin.getAttribute('#foldInvite','aria-expanded'),'true');
  assert.equal(await admin.innerText('#addr'),base);
 };
 await fold();
 assert.equal(await admin.innerText('#pin'),pin);
 console.log('PASS fold invitation and restore unexpired QR and address');
 await admin.waitForFunction(()=>/^4:5[0-7]/.test(document.querySelector('#time').textContent));
 await admin.click('#renew');
 await admin.waitForFunction(()=>/^(5:00|4:59)/.test(document.querySelector('#time').textContent));
 assert.equal(await admin.innerText('#addr'),base);
 assert.equal(await admin.innerText('#pin'),pin);
 assert.equal(await admin.textContent('#fp'),before);
 assert.equal(await probe(base,'renew'),403);
 console.log('PASS host-only timer renewal without replacing address, PIN or certificate');
 assert.match(base,/^https:\/\/127.0.0.1:\d+$/);
 const saw=text=>admin.waitForFunction(t=>document.querySelector('#recent').textContent.includes(t),text);
 await admin.click('#diagnosis summary');await admin.click('#mark');await saw('手动标记扫码开始');
 await admin.waitForSelector('#hint');
 const stalled=require('node:net').connect(Number(new URL(base).port),'127.0.0.1');
 await new Promise((ok,bad)=>{stalled.once('connect',ok);stalled.once('error',bad)});
 await saw('距手动标记');await delay(550);stalled.destroy();
 await admin.waitForFunction(()=>/握手未完成 · \d{3,} ms/.test(document.querySelector('#recent').textContent));
 assert.equal(await probe(base,'mark'),403);
 console.log('PASS marker, delayed connection without TLS, host-only diagnostics');
 // The normal test browser is allowed to trust the local test certificate.
 // Check the real rejection path first with a separate validating HTTPS client.
 const certificateError=await new Promise(resolve=>{
  https.get(base,{agent:false,rejectUnauthorized:true},res=>{res.resume();resolve('unexpected-success')})
   .on('error',e=>resolve(e.code));
 });
 assert.ok(['SELF_SIGNED_CERT_IN_CHAIN','UNABLE_TO_VERIFY_LEAF_SIGNATURE','UNABLE_TO_GET_ISSUER_CERT_LOCALLY'].includes(certificateError),certificateError);
 const validate=address=>new Promise((ok,bad)=>{
  https.get(address,{ca:root.toString(),rejectUnauthorized:true,agent:false},res=>{
   assert.ok(res.socket.authorized);assert.equal(res.statusCode,200);
   const peer=res.socket.getPeerCertificate();assert.equal(peer.subjectaltname,'IP Address:127.0.0.1');
   res.resume();ok(peer.fingerprint256);
  }).on('error',bad)
 });
 const leafFingerprint=await validate(base);
 assert.equal(leafFingerprint.replaceAll(':',' '),before);
 console.log('PASS certificate-only setup, root fingerprint, private CA verified by strict TLS');
 await admin.waitForFunction(()=>/握手未完成|尚未请求页面/.test(document.querySelector('#recent').textContent));
 const compat=await newTab(true);
 await compat.addInitScript(()=>{
  Object.defineProperty(window,'sessionStorage',{get(){throw new DOMException('Storage disabled','SecurityError')}});
  Object.defineProperty(AbortSignal,'timeout',{value:undefined});
  HTMLFormElement.prototype.requestSubmit=undefined;
 });
 const requests=[];
 compat.on('request',r=>requests.push(new URL(r.url()).pathname));
 await compat.goto(base);await compat.waitForSelector('#pair');await saw('配对页已加载');
 await admin.waitForFunction(()=>/已建立 HTTPS 连接 · \d+ ms/.test(document.querySelector('#recent').textContent));
 assert.ok(!requests.some(p=>/\.(css|js|svg)$/.test(p)));
 await compat.goto(base+'/#'+pin);await compat.waitForSelector('#verify');
 await saw('已收到配对申请');
 await saw('申请响应 HTTP 200');
 await saw('浏览器报告');
 await admin.click('.reject');await compat.waitForSelector('#message');await compat.close();
 await admin.waitForFunction(p=>document.getElementById('pin').innerText!==p,pin);
 const refreshed=await admin.innerText('#pin');
 console.log('PASS certificate rejection diagnosis, guest page without subresources, blocked storage and QR auto-join');
 assert.equal(await probe(base,'state'),403);
 assert.equal(await probe(base,'state',url.split('#')[1]),403);
 assert.equal(await probe(base,'join','','https://invalid.example'),403);
 console.log('PASS isolated roles + origin');
 const name='收发测试 🐟.txt',body=Buffer.from('hello 世界\n'.repeat(3000));
 assert.ok(await admin.locator('#drop').isDisabled());
 phone=await newTab(true,'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)');
 await phone.goto(base+'/#'+refreshed);await phone.waitForSelector('#verify');
 await admin.waitForSelector('.request');
 assert.equal(await admin.innerText('.verifyCode'),await phone.innerText('#verify'));
 assert.equal(await phone.locator('.row').count(),0);
 await admin.click('.reject');await phone.waitForSelector('#message');
 await admin.waitForFunction(p=>document.getElementById('pin').innerText!==p,refreshed);
 console.log('PASS reject and rotate code');
 const pin2=await admin.innerText('#pin');
 await phone.goto(base);await phone.fill('#code',pin2);await phone.click('#pair button');
 await admin.click('.allow');
 await admin.waitForSelector('#targets .recipient[aria-pressed=true]');
 assert.match(await admin.innerText('#dropNote'),/16 GiB/);
 await admin.setInputFiles('#picker',{name,mimeType:'text/plain',buffer:body});
 await admin.getByText(name,{exact:true}).waitFor();
 await phone.getByText(name,{exact:true}).waitFor();
 await admin.waitForSelector('#renew',{state:'hidden'});
 assert.equal(await phone.innerText('#hostName'),'LanBridge Test');
 assert.equal(await phone.innerText('#hostIp'),new URL(base).hostname);
 assert.equal(await admin.isVisible('#hostInfo'),false);
 await fold();
 assert.equal(await admin.innerText('#pin'),pin2);
 assert.equal(await phone.isVisible('#foldInvite'),false);
 console.log('PASS paired phone shows host name and host IP');
 assert.equal(await phone.evaluate(async()=>{
  const response=await fetch('/api/state',{method:'POST',headers:{'X-Session':sessionStorage.getItem('key')}});
  return (await response.json()).recent
 }),null);
 await phone.evaluate(()=>document.getElementById('hostName').textContent='LANBRIDGE-LONG-NAME-'.repeat(5));
 for(const width of [320,390,768]){
  await phone.setViewportSize({width,height:844});
  assert.ok(await phone.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
 }
 await phone.setViewportSize({width:390,height:844});
 await phone.evaluate(()=>document.getElementById('hostName').textContent='LanBridge Test');
 await shot(phone,'mobile');
 await assertDownload(phone,name,body);console.log('PASS host to guest');
 const f2=Buffer.alloc(2097153,111);
 await phone.setInputFiles('#picker',{name:'返回.bin',mimeType:'application/octet-stream',buffer:f2});
 await admin.getByText('返回.bin',{exact:true}).waitFor();
 await assertDownload(admin,'返回.bin',f2);console.log('PASS guest to host');
 await phone.click('#words');await phone.fill('#text','<b>私密内容</b>');await phone.click('#sendText');
 await admin.getByText('<b>私密内容</b>',{exact:true}).waitFor();
 await shot(admin,'active');
 assert.equal(await phone.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),true);
 const recall=(page,text)=>page.locator('.row').filter({hasText:text}).getByRole('button',{name:'撤回'});
 for(const [sender,receiver,label] of [[admin,phone,name],[phone,admin,'返回.bin'],[phone,admin,'<b>私密内容</b>']]){
  assert.equal(await recall(sender,label).count(),1);
  assert.equal(await recall(receiver,label).count(),0);
 }
 const forbidden=await admin.evaluate(async()=>{
  const headers={'X-Session':sessionStorage.getItem('key')};
  const s=await (await fetch('/api/state',{method:'POST',headers})).json();
  const received=s.items.filter(i=>!i.mine);
  return Promise.all(received.map(async item=>(await fetch('/api/remove',{method:'POST',headers:{...headers,'X-Value':item.id}})).status));
 });
 assert.deepEqual(forbidden,[403,403]);
 await recall(phone,'<b>私密内容</b>').click();await phone.click('#yes');
 await admin.getByText('<b>私密内容</b>',{exact:true}).waitFor({state:'hidden'});
 await recall(phone,'返回.bin').click();await phone.click('#yes');
 await admin.getByText('返回.bin',{exact:true}).waitFor({state:'hidden'});
 console.log('PASS sender-only recall for files and text, host cannot recall incoming items');
 const partSize=4*1024*1024;
 const large=Buffer.alloc(2*partSize+27,71);
 large.fill(72,partSize);large.fill(73,2*partSize);
 const offsets=[];
 let lost=false;
 await phone.route('**/api/part',async route=>{
  const pos=Number(route.request().headers()['x-offset']);
  offsets.push(pos);
  if(pos===partSize&&!lost){
   lost=true;
   await route.abort('failed');return;
  }
  await route.continue();
 });
 await phone.click('#files');
 await phone.setInputFiles('#picker',{name:'断点测试.bin',mimeType:'application/octet-stream',buffer:large});
 await phone.waitForFunction(()=>document.getElementById('speed').textContent.includes('重试'));
 assert.equal(await admin.getByText('断点测试.bin',{exact:true}).count(),0);
 assert.equal(await phone.locator('#progress progress').getAttribute('value'),'49');
 await shot(phone,'retry');
 await phone.getByText('断点测试.bin',{exact:true}).waitFor();
 await phone.unroute('**/api/part');
 assert.deepEqual(offsets,[0,partSize,partSize,2*partSize]);
 const received=admin.locator('.row').filter({hasText:'断点测试.bin'});
 await received.waitFor();
 // Exercise streaming and reconnect with a temporary in-memory destination.
 await admin.evaluate(()=>{
  const fetchOriginal=window.fetch;
  window.saveResult={count:0,offsets:[],valid:true};
  window.showSaveFilePicker=async()=>({createWritable:async()=>({
   async write(chunk){
    for(const byte of chunk){
     if(byte!==71+Math.floor(window.saveResult.count/4194304))window.saveResult.valid=false;
     window.saveResult.count++;
    }
   },async close(){window.saveResult.done=true},async abort(){window.saveResult.failed=true}
  })});
  window.fetch=async(input,options)=>{
   if(input!=='/api/download')return fetchOriginal(input,options);
   window.saveResult.offsets.push(Number(options.headers['X-Offset']||0));
   const res=await fetchOriginal(input,options);
   if(window.saveResult.offsets.length!==1)return res;
   const reader=res.body.getReader();
   const {value}=await reader.read();await reader.cancel();
   return new Response(value,{headers:res.headers,status:res.status});
  };
 });
 await received.getByText('下载').click();
 await admin.waitForFunction(()=>window.saveResult.done||window.saveResult.failed);
 const saved=await admin.evaluate(()=>window.saveResult);
 assert.ok(saved.done&&saved.valid);
 assert.equal(saved.count,large.length);
 assert.equal(saved.offsets.length,2);
 assert.ok(saved.offsets[1]>0);
 await recall(phone,'断点测试.bin').click();
 assert.equal(await phone.innerText('#recallName'),'断点测试.bin');
 await shot(phone,'recall');
 await phone.click('#no');
 assert.equal(await received.count(),1);
 await recall(phone,'断点测试.bin').click();await phone.click('#yes');
 await received.waitFor({state:'hidden'});
 console.log('PASS interrupted web upload and streamed download resume, safe recall confirmation');
 const old=await phone.evaluate(()=>sessionStorage.getItem('key'));
 await admin.waitForSelector('#devices .device');
 assert.match(await admin.innerText('#devices'),/iPhone.*[\s\S]*127\.0\.0\.1/);
 assert.equal(await admin.isVisible('#qr'),true);
 assert.equal(await admin.innerText('#pin'),pin2);
 await phone.click('.rename');await phone.fill('#nickname','我的手机');await phone.click('#yes');
 await admin.locator('#devices').getByText('我的手机').waitFor();
 await phone.waitForFunction(()=>sessionStorage.getItem('deviceNickname')==='我的手机');
 const tablet=await newTab(true,'Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)');
 const laptop=await newTab(false,'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)');
 const readQr=async()=>{
  const jsQR=require('jsqr');
  const {side,base64}=await admin.evaluate(()=>{
   const canvas=document.getElementById('qr'),side=canvas.width;
   const pixels=canvas.getContext('2d').getImageData(0,0,side,side).data;
   let str='';for(let i=0;i<pixels.length;i+=4096)str+=String.fromCharCode(...pixels.subarray(i,i+4096));
   return {side,base64:btoa(str)}
  });
  return jsQR(new Uint8ClampedArray(Buffer.from(base64,'base64')),side,side).data;
 };
 const invite=await readQr();
 assert.equal(invite,base+'/#'+pin2);
 // Older desktops have no file limit header. Only selected peers should cap the transfer.
 await laptop.route('**/api/join',route=>{
  const headers=route.request().headers();
  delete headers['x-file-limit'];
  return route.continue({headers});
 });
 await Promise.all([tablet.goto(invite),laptop.goto(invite)]);
 for(const page of [tablet,laptop])await page.waitForSelector('#verify');
 await admin.locator('.request').nth(1).waitFor();await shot(admin,'pending');
 for(const page of [tablet,laptop]){
  const code=await page.innerText('#verify');
  await admin.locator('.request').filter({hasText:code}).locator('.allow').click();
  await page.waitForSelector('#active');
 }
 await admin.locator('.device').nth(2).waitFor();
 await admin.waitForSelector('#qr',{state:'hidden'});
 await shot(admin,'three');
 assert.match(await admin.innerText('#devices'),/iPad/);
 assert.match(await admin.innerText('#devices'),/Mac/);
 await Promise.all([phone,tablet,laptop].map(async p=>{
  await p.locator('.device').nth(2).waitFor();
  assert.equal(await p.locator('#devices small').count(),1);
 }));
 console.log('PASS QR decoding after pairing, two simultaneous requests, names + IP, three distinct sessions');
 const fourth=await newTab(true,'Mozilla/5.0 (Linux; Android 13; K) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36');
 await fourth.addInitScript(()=>{
  Object.defineProperty(navigator,'userAgentData',{value:{getHighEntropyValues:async()=>({model:'Pixel 9 Pro'})}});
 });
 await fourth.goto(invite);await fourth.getByText(/3 个接入名额已满/).waitFor();
 const pages=[phone,tablet,laptop];
 for(const p of [tablet,laptop])assert.equal(await p.locator('.row').count(),0);
 await phone.click('#words');
 assert.ok(await phone.locator('#sendText').isDisabled());
 await phone.click('#keyCheck summary');
 await tablet.click('#keyCheck summary');
 const remotePrint=await phone.locator('#keyCodes>div').filter({hasText:'iPad'}).locator('code').innerText();
 assert.ok(remotePrint===await tablet.locator('#keyCodes code').first().innerText());
 await phone.click('#keyCheck summary');
 await tablet.click('#keyCheck summary');
 await phone.locator('#targets button').filter({hasText:'iPad'}).focus();
 await phone.keyboard.press('Space');
 assert.equal(await phone.locator('#targets [aria-pressed=true]').count(),1);
 await phone.fill('#text','定向文字');await phone.click('#sendText');
 await tablet.getByText('定向文字',{exact:true}).waitFor();
 await phone.click('#files');
 assert.match(await phone.innerText('#dropNote'),/16 GiB/);
 const secretFile=Buffer.from('selected devices only');
 await phone.setInputFiles('#picker',{name:'定向文件.bin',mimeType:'application/octet-stream',buffer:secretFile});
 await tablet.getByText('定向文件.bin',{exact:true}).waitFor();
 await assertDownload(tablet,'定向文件.bin',secretFile);
 const id=await tablet.evaluate(()=>state.items.find(i=>i.name==='定向文件.bin').id);
 for(const page of [laptop,admin]){
  const result=await page.evaluate(async id=>{
   const s=await api('state');
   const response=await fetch('/api/download',{method:'POST',headers:{'X-Generation':s.generation},body:new URLSearchParams({session:key,id})});
   return [s.items.some(i=>i.id===id||i.seal.from===s.devices.find(d=>d.kind==='iPhone').key),response.status];
  },id);
  assert.deepEqual(result,[false,404]);
  assert.equal(await page.locator('.row').filter({hasText:'定向'}).count(),0);
 }
 assert.ok(await tablet.evaluate(async id=>{
  const s=await api('state');
  const data=JSON.stringify(s.items);
  const response=await fetch('/api/download',{method:'POST',headers:{'X-Generation':s.generation},body:new URLSearchParams({session:key,id})});
  return !data.includes('定向')&&!(await response.text()).includes('selected devices only');
 },id));
 console.log('PASS encrypted guest to guest transfer excludes paired laptop and host, direct downloads denied');
 await phone.waitForFunction(()=>document.getElementById('toast').hidden||!document.getElementById('toast').getClientRects().length).catch(()=>{});
 await shot(phone,'encrypted');
 for(const p of pages)await p.click('#everyone');
 assert.match(await phone.innerText('#dropNote'),/4 GiB/);
 assert.ok(await phone.evaluate(async()=>{
  await send([{size:4*1024**3+1}]);
  return document.getElementById('toast').textContent.includes('4 GiB');
 }));
 console.log('PASS file limit follows selected peer versions and blocks oversized sends before upload');
 await Promise.all(pages.map(async (p,n)=>{
  await p.click('#files');
  await p.setInputFiles('#picker',{name:'并发'+n+'.bin',mimeType:'application/octet-stream',buffer:Buffer.alloc(1048576+n,10+n)});
 }));
 for(let n=0;n<3;n++)await admin.getByText('并发'+n+'.bin',{exact:true}).waitFor();
 await Promise.all(pages.map(async p=>{
  const row=p.locator('.row').filter({hasText:'并发1.bin'});
  const [file]=await Promise.all([p.waitForEvent('download'),row.locator('.soft').click()]);
  assert.deepEqual(fs.readFileSync(await file.path()),Buffer.alloc(1048577,11));
 }));
 const removeOther=await laptop.evaluate(async()=>{
  const headers={'X-Session':sessionStorage.getItem('key')};
  const s=await (await fetch('/api/state',{method:'POST',headers})).json();
  const other=s.items.find(i=>i.id===state.items.find(x=>x.name==='并发1.bin').id);
  return (await fetch('/api/remove',{method:'POST',headers:{...headers,'X-Value':other.id}})).status;
 });
 assert.equal(removeOther,403);
 console.log('PASS 4th refused, concurrent uploads/downloads with byte checks, owner-only remove');
 await admin.locator('.device').filter({hasText:'我的手机'}).locator('.kick').click();await admin.click('#yes');
 await admin.waitForSelector('#qr');await phone.waitForSelector('#message');
 assert.equal(await probe(base,'state',old),403);
 await laptop.getByText('并发0.bin',{exact:true}).waitFor({state:'hidden'});
 assert.equal(await tablet.getByText('并发1.bin',{exact:true}).count(),1);
 await admin.click('#inviteToggle');await admin.waitForSelector('#qr',{state:'hidden'});
 await admin.click('#inviteToggle');await admin.waitForSelector('#qr');
 const nextQr=await readQr();
 await fourth.goto(base);await fourth.goto(nextQr);await fourth.waitForSelector('#verify');
 await admin.locator('.request').getByText('Pixel 9 Pro').waitFor();
 await admin.click('.allow');await fourth.waitForSelector('#active');
 await admin.locator('#devices').getByText('Pixel 9 Pro').waitFor();
 console.log('PASS Android model in pending and connected device lists');
 await tablet.click('#off');await tablet.click('#yes');await tablet.waitForSelector('#message');
 await admin.waitForSelector('#qr');
 await laptop.waitForFunction(()=>state.devices.length===2);
 await laptop.click('#everyone');
 await laptop.click('#words');await laptop.fill('#text','其他设备仍能传输');await laptop.click('#sendText');
 await fourth.getByText('其他设备仍能传输',{exact:true}).waitFor();
 console.log('PASS per-device kick, pause, resume, replace and voluntary leave');
 await admin.click('#off');await admin.click('#yes');await admin.waitForSelector('#setup');
 await saw('局域网监听结束');
 await admin.waitForSelector('#copyLog');
 assert.equal(await admin.locator('.row').count(),0);
 assert.equal(fs.readdirSync(data).filter(n=>n.startsWith('LanBridge-')).length,0);
 assert.equal(await probe(base,'state',old).catch(()=>0),0);
 console.log('PASS temp cleanup + listener shutdown');
 await admin.click('#on');await admin.waitForSelector('#pin');
 const base2=await admin.innerText('#addr');
 assert.notEqual(await validate(base2),leafFingerprint);
 console.log('PASS trusted identity reused after ending and reopening sharing');
 assert.equal(await probe(base2,'state',old),403);
 const macGuest=await newTab(false);
 await macGuest.goto(base2);
 const macName='工作室的 MacBook Pro · 测试';
 const initialCode=await admin.innerText('#pin');
 const status=await macGuest.evaluate(async([code,computer])=>{
  const res=await fetch('/api/join',{method:'POST',headers:{
   'X-Public-Key':await seal.join(),'X-Value':code,'X-Device':'Mac','X-LanBridge-Desktop':'1',
   'X-LanBridge-Computer':encodeURIComponent(computer)
  }});
  return res.status;
 },[initialCode,macName]);
 assert.equal(status,200);
 await admin.locator('.request').getByText(macName,{exact:true}).waitFor();
 assert.equal(await admin.locator('.request small').innerText(),'127.0.0.1');
 assert.ok(!(await admin.innerText('#recent')).includes(macName));
 await admin.click('.reject');
 await admin.waitForFunction(code=>document.getElementById('pin').innerText!==code,initialCode);
 await macGuest.close();
 console.log('PASS host sees native Mac name and IP before approval');
 await phone.goto(base2+'/#'+await admin.innerText('#pin'));
 await admin.click('.allow');
 await phone.waitForSelector('#active');
 assert.equal(await phone.locator('.row').count(),0);
 await phone.click('#off');await phone.click('#yes');await phone.waitForSelector('#message');
 await admin.waitForSelector('#setup');await delay(1000);
 assert.equal(await probe(base2,'state',old).catch(()=>0),0);
 console.log('PASS new pairing, stale session and guest disconnect');
 await admin.click('#quit');await admin.click('#yes');
 for(let n=0;proc.exitCode==null && n<40;n++)await delay(100);
 assert.equal(proc.exitCode,0);console.log('PASS exit');
 const report=fs.readFileSync(path.join(data,'logs','connection.log'),'utf8');
 for(const field of ['电脑根证书响应 HTTP 200','iPhone 描述文件响应 HTTP 200','证书设置页响应 HTTP 200','手动标记扫码开始','握手未完成','浏览器报告','配对页响应 HTTP 200','主机允许连接','局域网监听结束'])assert.ok(report.includes(field),field);
 for(const field of ['Pixel 9 Pro','我的手机',url.split('#')[1],name,'私密内容','127.0.0.1','https://','X-Session','返回.bin'])assert.ok(!report.includes(field),'sensitive metadata leaked');
 assert.ok(!report.includes(' '+pin+' '));
 console.log('PASS sanitized local trace retained after shutdown');
}
main().catch(async e=>{console.error(e.message.slice(0,450));process.exitCode=1;
 for(const page of [admin,phone])if(page)console.log((await page.locator('body').innerText().catch(()=>'' )).slice(-280))
}).finally(async()=>{if(browser)await browser.close();if(proc.exitCode==null)proc.kill()})
