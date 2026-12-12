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
 await admin.goto(url);await admin.waitForSelector('#on');await shot(admin,'start');
 await admin.click('#on');await admin.waitForSelector('#pin');await shot(admin,'qr');
 const base=await admin.innerText('#addr'),pin=await admin.innerText('#pin');
 assert.match(base,/^https:\/\/127.0.0.1:\d+$/);
 assert.equal(await probe(base,'state'),403);
 assert.equal(await probe(base,'state',url.split('#')[1]),403);
 assert.equal(await probe(base,'join','','https://invalid.example'),403);
 console.log('PASS isolated roles + origin');
 const name='收发测试 🐟.txt',body=Buffer.from('hello 世界\n'.repeat(3000));
 await admin.setInputFiles('#picker',{name,mimeType:'text/plain',buffer:body});
 await admin.getByText(name,{exact:true}).waitFor();
 phone=await newTab(true,'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)');
 await phone.goto(base+'/#'+pin);await phone.waitForSelector('#verify');
 await admin.waitForSelector('.request');
 assert.equal(await admin.innerText('.verifyCode'),await phone.innerText('#verify'));
 assert.equal(await phone.locator('.row').count(),0);
 await admin.click('.reject');await phone.waitForSelector('#message');
 await admin.waitForFunction(p=>document.getElementById('pin').innerText!==p,pin);
 console.log('PASS reject and rotate code');
 const pin2=await admin.innerText('#pin');
 await phone.goto(base);await phone.fill('#code',pin2);await phone.click('#pair button');
 await admin.click('.allow');
 await phone.getByText(name,{exact:true}).waitFor();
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
 await admin.locator('.row .plain').first().click();await admin.click('#yes');await phone.getByText('<b>私密内容</b>',{exact:true}).waitFor({state:'hidden'});
 console.log('PASS literal text and remove');
 const old=await phone.evaluate(()=>sessionStorage.getItem('key'));
 await admin.waitForSelector('#devices .device');
 assert.match(await admin.innerText('#devices'),/iPhone.*[\s\S]*127\.0\.0\.1/);
 assert.equal(await admin.isVisible('#qr'),true);
 assert.equal(await admin.innerText('#pin'),pin2);
 await phone.click('.rename');await phone.fill('#nickname','我的手机');await phone.click('#yes');
 await admin.locator('#devices').getByText('我的手机').waitFor();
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
 const fourth=await newTab(false);
 await fourth.goto(invite);await fourth.getByText(/3 个接入名额已满/).waitFor();
 const pages=[phone,tablet,laptop];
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
  const other=s.items.find(i=>i.name==='并发1.bin');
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
 await admin.click('.allow');await fourth.waitForSelector('#active');
 await tablet.click('#off');await tablet.click('#yes');await tablet.waitForSelector('#message');
 await admin.waitForSelector('#qr');
 await laptop.click('#words');await laptop.fill('#text','其他设备仍能传输');await laptop.click('#sendText');
 await fourth.getByText('其他设备仍能传输',{exact:true}).waitFor();
 console.log('PASS per-device kick, pause, resume, replace and voluntary leave');
 await admin.click('#off');await admin.click('#yes');await admin.waitForSelector('#setup');
 assert.equal(await admin.locator('.row').count(),0);
 assert.equal(fs.readdirSync(data).filter(n=>n.startsWith('LanBridge-')).length,0);
 assert.equal(await probe(base,'state',old).catch(()=>0),0);
 console.log('PASS temp cleanup + listener shutdown');
 await admin.click('#on');await admin.waitForSelector('#pin');
 const base2=await admin.innerText('#addr');
 assert.equal(await probe(base2,'state',old),403);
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
}
main().catch(async e=>{console.error(e.message.slice(0,450));process.exitCode=1;
 for(const page of [admin,phone])if(page)console.log((await page.locator('body').innerText().catch(()=>'' )).slice(-280))
}).finally(async()=>{if(browser)await browser.close();if(proc.exitCode==null)proc.kill()})

