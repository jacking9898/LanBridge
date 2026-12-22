'use strict';
const $=id=>document.getElementById(id);
const show=(id,visible)=>$(id).hidden=!visible;
const set=(id,str)=>$(id).textContent=str;
const host=location.hostname==='127.0.0.1' && location.protocol==='http:';
document.body.classList.add(host?'host':'guest');
$(host?'hostArt':'guestArt').append($('connectionArt').content.cloneNode(true));
const fragment=location.hash.slice(1);
try{history.replaceState(null,'','/')}catch{}
function saveKey(value){
 try{if(value)sessionStorage.setItem('key',value);else sessionStorage.removeItem('key')}catch{}
}
function savedKey(){try{return sessionStorage.getItem('key')||''}catch{return ''}}
if(host && fragment)saveKey(fragment);
let key=host&&fragment?fragment:savedKey(), state, stopped=false, busy=false, current, timer, pollTimer;
let lastQr='',lastList='',lastDevices='',lastQueue='',action=null,revision=0,failed=0;
function deviceType(){
 const ua=navigator.userAgent;
 if(/iPad/.test(ua)||(/Macintosh/.test(ua)&&navigator.maxTouchPoints>1))return 'iPad';
 if(/iPhone|iPod/.test(ua))return 'iPhone';
 if(/Android/.test(ua))return /Mobile/.test(ua)?'Android':'AndroidTablet';
 if(/Windows/.test(ua))return 'Windows';
 if(/Macintosh/.test(ua))return 'Mac';
 return /Linux/.test(ua)?'Linux':'Other';
}
// Only reuse a nickname the guest explicitly set in this tab and origin.
function savedNickname(){
 try{return sessionStorage.getItem('deviceNickname')||''}catch{return ''}
}
async function mobileModel(device){
 const android=device==='Android'||device==='AndroidTablet';
 if(!android&&device!=='iPhone'&&device!=='iPad')return '';
 try{
  if(navigator.userAgentData?.getHighEntropyValues){
   const hints=await Promise.race([
    navigator.userAgentData.getHighEntropyValues(['model']),
    new Promise(resolve=>setTimeout(resolve,200))
   ]);
   if(hints?.model?.trim()&&hints.model!=='K')return hints.model.trim();
  }
 }catch{}
 // Older Android browsers sometimes include the model just before Build/.
 if(!android)return '';
 return navigator.userAgent.match(/Android[^)]*;\s*([^;()]{1,64}?)\s+Build\//i)?.[1].trim()||'';
}
async function deviceHeaders(){
 const device=deviceType(),headers={'X-Device':device};
 try{
  const nickname=savedNickname();
  if(nickname&&nickname.length<=48)headers['X-Device-Nickname']=encodeURIComponent(nickname);
  else{
   const model=await mobileModel(device);
   if(model&&model.length<=48)headers['X-Device-Model']=encodeURIComponent(model);
  }
 }catch{}
 return headers;
}
const paths={
 phone:'M7 2h10q2 0 2 2v16q0 2-2 2H7q-2 0-2-2V4q0-2 2-2M10 18h4',
 screen:'M2 5h20v13H2zM8 22h8m-4-4v4',
 upload:'M12 16V3m-5 5 5-5 5 5M3 15v4q0 2 2 2h14q2 0 2-2v-4',
 tray:'M2 13 6 4h12l4 9v6q0 2-2 2H4q-2 0-2-2Zm0 0h6l2 3h4l2-3h6',
 copy:'M10 8h10q1 0 1 1v11q0 1-1 1H10q-1 0-1-1V9q0-1 1-1Zm5-4V3H3v12h2',
 refresh:'M20 10A8 8 0 1 0 19 16M20 4v6h-6',
 lock:'M6 10h12q2 0 2 2v7q0 2-2 2H6q-2 0-2-2v-7q0-2 2-2Zm1 0V7a5 5 0 0 1 10 0v3m-5 5v2',
 link:'M9 15 15 9M6 13l-1 1a4 4 0 1 0 6 6l3-3a4 4 0 0 0 0-6m4 0 1-1a4 4 0 1 0-6-6l-3 3a4 4 0 0 0 0 6',
 file:'M5 3h9l5 5v13H5Zm9 0v6h5M9 13h6m-6 4h4',
 note:'M3 4h18v13H9l-6 4Zm5 5h8m-8 4h5',
 remove:'M9 5 3 11l6 6M3 11h10q8 0 8 8',
 download:'M12 3v13m-5-5 5 5 5-5M3 16v5h18v-5'
};
function icon(k){
 const el=document.createElementNS('http://www.w3.org/2000/svg','svg');
 for(const [a,v] of Object.entries({viewBox:'0 0 24 24',fill:'none',stroke:'currentColor','stroke-width':1.8,'stroke-linecap':'round','stroke-linejoin':'round','aria-hidden':'true'}))el.setAttribute(a,v);
 const p=document.createElementNS(el.namespaceURI,'path');p.setAttribute('d',paths[k]);el.append(p);return el;
}
document.querySelectorAll('[data-i]').forEach(el=>el.prepend(icon(el.dataset.i)));
function toast(s){set('toast',s);show('toast',true);clearTimeout(timer);timer=setTimeout(()=>show('toast',false),4000)}
function finish(title,description){
 stopped=true;closeSave?.();seal.clear();current?.abort();clearTimeout(pollTimer);$('dialog').close();saveKey('');
 for(const id of ['workspace','join','offline','quit'])show(id,false);
 $('items').replaceChildren();$('text').value='';$('targets').replaceChildren();$('keyCodes').replaceChildren();
 action=null;key='';state=null;set('notice',title);set('detail',description);show('message',true);
}
function pageTimings(){
 try{
  const t=performance.getEntriesByType('navigation')[0];
  if(!t||!t.responseStart)return {};
  const secure=t.secureConnectionStart||t.connectEnd;
  const ms=[t.connectStart,secure-t.connectStart,t.connectEnd-secure,t.responseStart-t.requestStart,performance.now()-t.responseStart];
  if(ms.every(n=>Number.isFinite(n)&&n>=0&&n<999999))return {'X-Page-Ms':ms.map(Math.round).join(',')};
 }catch{}
 return {};
}
async function api(op,value='',body=null){
 const headers={'X-Session':key,'X-Value':value,'X-Generation':state?.generation||''};
 if(op==='join'){
  headers['X-Public-Key']=await seal.join();
  headers['X-File-Limit']=String(seal.fileLimit);
  Object.assign(headers,await deviceHeaders());
  if(/^\d{6}$/.test(fragment)&&!state)Object.assign(headers,initialTimings);
 }
 if(op==='rename'){headers['X-Name']=encodeURIComponent(body);body=null}
 const waitForUnlock=host&&['on','trust','certificate','expand'].includes(op);
 const controller=new AbortController(),timeout=setTimeout(()=>controller.abort(),waitForUnlock?90000:10000);
 let res;
 try{res=await fetch('/api/'+op,{method:'POST',headers,body,signal:controller.signal})}
 finally{clearTimeout(timeout)}
 if(!res.ok){const err=new Error(await res.text()||'操作失败');err.status=res.status;throw err}
 return res.headers.get('content-type')?.includes('json')?res.json():null;
}
async function run(op,val,body){
 try{await api(op,val,body);await poll();return true}
 catch(e){toast(e.status?e.message:'连接失败，请重试');return false}
}
function ask(title,desc,label,fn,nickname,item){
 if($('dialog').open)return;
 $('dialog').classList.toggle('recalling',!!item);
 show('recallPreview',!!item);
 set('recallName',item?.text||item?.name||'');
 set('recallSize',item?'我发送的 · '+size(item.size):'');
 set('question',title);set('explain',desc);set('yes',label);set('no','取消');
 show('nickname',!!nickname);$('nickname').value=nickname||'';action=fn;$('dialog').showModal();
 if(nickname){$('nickname').focus();$('nickname').select()}else $('no').focus();
}
function answer(ok){
 const cb=action;action=null;$('dialog').close();cb?.(ok,$('nickname').value.trim())
}
$('nickname').onkeydown=e=>{if(e.key==='Enter'&&!e.isComposing)answer(true)};
$('dialog').oncancel=e=>{e.preventDefault();answer(false)};
$('no').onclick=()=>answer(false);$('yes').onclick=()=>answer(true);
function qr(value,id='qr'){
 if(value===lastQr)return;
 lastQr=value;const data=makeCode(value),c=$(id),n=data.length;
 c.width=c.height=(n+8)*10;
 const ctx=c.getContext('2d');ctx.fillStyle='white';ctx.fillRect(0,0,c.width,c.height);
 ctx.fillStyle='#112f2b';data.forEach((row,y)=>row.forEach((v,x)=>{if(v)ctx.fillRect((x+4)*10,(y+4)*10,10,10)}));
}
function size(n){
 let u=0;while(n>=1024&&u<3){n/=1024;u++}
 return Number(n.toFixed(1))+' '+['B','KiB','MiB','GiB'][u];
}
async function copy(s){
 try{await navigator.clipboard.writeText(s);toast('已复制')}
 catch{window.prompt('请手动复制',s)}
}
function make(tag,cls,label){
 const e=document.createElement(tag);e.className=cls;if(label)e.textContent=label;return e
}
function list(items){
 const ids=items.map(i=>JSON.stringify([i.id,i.seal.id,i.sender,i.mine])).join(',');
 if(ids===lastList)return;
 lastList=ids;set('count',items.length);show('empty',!items.length);$('items').replaceChildren();
 for(const i of items){
  const row=make('div','row'),info=make('div','info'),type=make('span','filetype'+(i.text?' note':''));
  type.append(icon(i.text?'note':'file'));
  info.append(make('b','',i.text||i.name),make('small','',(i.mine?'我发送的':i.sender)+' · '+size(i.size)));
  const save=make('button','soft',i.text?'复制':mobileSave()?'保存':'下载');save.prepend(icon(i.text?'copy':'download'));
  save.onclick=()=>i.text?copy(i.text):download(i);
  row.append(type,info,save);
  if(i.mine===true){
   const remove=make('button','recall');remove.title='撤回';remove.setAttribute('aria-label','撤回');remove.append(icon('remove'),make('span','','撤回'));
   remove.onclick=()=>ask(i.text?'撤回文字':'撤回文件','撤回后，共享区内所有设备都将看不到这条内容。已保存的副本会保留。','确认撤回',ok=>ok&&run('remove',i.id),null,i);
   row.append(remove)
  }
  $('items').append(row);
 }
}
let roster='',selected=new Set();
async function keyCodes(own,users){
 const area=$('keyCodes');
 area.replaceChildren();
 const codes=await Promise.all([{name:'本机',key:own},...users].map(async user=>{
  const digest=await crypto.subtle.digest('SHA-256',new TextEncoder().encode(user.key));
  const hex=Array.from(new Uint8Array(digest).slice(0,12),b=>b.toString(16).padStart(2,'0')).join('').toUpperCase();
  const row=make('div','',user.name);
  row.append(make('code','',hex.match(/.{4}/g).join(' ')));
  return row;
 }));
 if(!stopped&&state?.ownKey===own&&users===state.recipients)area.replaceChildren(...codes);
}
function recipients(s){
 const users=s.recipients||[];
 const ids=users.map(d=>d.key).join(',');
 const area=$('targets');
 const check=$('keyCheck');
 const signature=JSON.stringify([s.ownKey,...users.map(d=>[d.key,d.name])]);
 if(check.dataset.roster!==signature){
  check.dataset.roster=signature;
  $('keyCodes').replaceChildren();
  if(users.length)keyCodes(s.ownKey,users);
 }
 if(roster!==ids){
  selected=new Set(!roster&&users.length===1?[users[0].key]:[]);
  roster=ids;
  area.replaceChildren();
  for(const d of users){
   const chip=make('button','recipient',d.name);
   chip.type='button';
   chip.onclick=()=>{
    if(selected.has(d.key))selected.delete(d.key);else selected.add(d.key);
    controls();
   };
   area.append(chip);
  }
 }else users.forEach((d,i)=>area.children[i].textContent=d.name);
 show('audience',!!users.length);show('everyone',users.length>1);
}
$('everyone').onclick=()=>{selected=new Set(state.recipients.map(d=>d.key));controls()};
function sendLimit(){
 const legacy=4*1024**3;
 let limit=Math.min(seal.fileLimit,state.fileLimit||legacy);
 for(const device of state.devices){
  if(selected.has(device.key))limit=Math.min(limit,device.fileLimit||legacy);
 }
 return limit;
}
function controls(){
 const enabled=state?.connected&&selected.size>0;
 $('everyone').disabled=busy;
 for(const [index,chip] of Array.from($('targets').children).entries()){
  chip.setAttribute('aria-pressed',String(selected.has(state.recipients[index].key)));
  chip.disabled=busy;
 }
 $('drop').disabled=$('sendText').disabled=busy||!enabled;
 $('text').disabled=!state?.connected;
 set('dropTitle',busy?'正在传输…':!enabled?(state?.connected?'请选择收件人':'请先连接设备'):host?'选择或拖放文件':'选择照片或文件');
 set('dropNote',enabled?'可多选 · 单个文件最大 '+size(sendLimit()):'仅发送方和所选收件人可以解密');
}
function deviceInfo(d){
 const info=make('div','info');
 info.append(make('b','',d.name+(d.mine?'（本机）':'')));
 if(d.ip)info.append(make('small','',d.ip));
 return info;
}
function renderDevices(s){
 const id=JSON.stringify(s.devices);
 if(id===lastDevices)return;
 lastDevices=id;$('devices').replaceChildren();
 for(const d of s.devices){
  const row=make('div','device');
  const type=make('span','device-icon');
  type.append(icon(['Windows','Mac','Linux'].includes(d.kind)?'screen':'phone'));
  row.append(type,deviceInfo(d));
  if(host||d.mine){
   const rename=make('button','plain rename','改名');
   const note=host?'所有已授权设备都能看到这个名称。':'所有已授权设备都能看到这个名称。本标签页重新连接此地址时会沿用昵称。';
   rename.onclick=()=>ask('修改设备名称',note,'保存',async(ok,name)=>{
    if(!ok||name===d.name)return;
    if(!name){toast('名称不能为空');return}
    if(await run('rename',d.id||'',name)&&!host){
     try{sessionStorage.setItem('deviceNickname',name)}catch{}
    }
   },d.name);
   row.append(rename);
  }
  if(host){
   const drop=make('button','plain kick','断开');
   drop.onclick=()=>ask('断开 '+d.name+'？',s.devices.length===1?'这是最后一台设备，断开后会清空共享区。':'这台设备发出的内容将被移除，其他设备仍可继续传输。','断开',ok=>ok&&run('kick',d.id));
   row.append(drop);
  }
  $('devices').append(row);
 }
}
function renderQueue(requests){
 const ids=requests.map(r=>r.id).join(',');
 if(ids===lastQueue)return;
 lastQueue=ids;show('requests',!!ids);$('queue').replaceChildren();
 for(const r of requests){
  const row=make('div','request'),allow=make('button','primary allow','允许连接'),deny=make('button','soft reject','拒绝');
  const info=deviceInfo(r);
  const status=r.changed?'证书已变化，请重新核对':r.known?'已自动验证':'请核对指纹';
  info.append(make('div','',r.certificate?status+' · '+r.certificate:'网页连接 · 无电脑证书'));
  row.append(info,make('b','verifyCode',r.code),deny,allow);
  async function decide(op){
   allow.disabled=deny.disabled=true;
   if(!await run(op,r.id))allow.disabled=deny.disabled=false;
  }
  allow.onclick=()=>{
   if(r.changed){
    ask('电脑证书已变化','上次 '+r.previous+'，当前 '+r.certificate+'。请在对方电脑上重新核对本机指纹，无法确认时请拒绝。','已核对并允许',ok=>ok&&decide('reverify'));
   }else decide('allow');
  };
  deny.onclick=()=>decide('reject');
  $('queue').append(row);
 }
}
function diagnostics(s){
 const log=$('recent'),data=JSON.stringify(s.recent);
 show('diagnosis',!!(s.pin||s.recent.length));show('mark',!!s.pin);
 set('logPath',s.logPath?'脱敏日志保存在 '+s.logPath:'本地文件写入失败，请复制上方日志。');
 if(log.dataset.rows===data)return;
 log.dataset.rows=data;log.replaceChildren();
 for(const r of s.recent){
  const line=make('div','',r.stage);
  line.prepend(make('small','',r.time+(r.connection?'  #'+r.connection+'  '+r.ip:'  主机')));log.append(line)
 }
 const index=s.recent.findIndex(r=>r.stage==='手动标记扫码开始');
 const rows=s.recent.slice(0,index<0?undefined:index);
 const saw=t=>rows.some(r=>r.stage.startsWith(t));
 set('hint',!s.address?'已停止监听。重新开启前仍可复制本轮记录。':
  saw('已收到配对申请')?'已收到配对申请，请查看申请响应和主机确认结果。':
  saw('配对页已加载')?'手机页面已启动，等待配对申请。':
  saw('浏览器已请求')?'已收到网页请求，等待手机报告页面启动。':
  saw('已建立 HTTPS')?'HTTPS 已建立，等待浏览器请求页面。':
  saw('已连到主机')?'连接已到电脑，尚未看到成功的 HTTPS 握手。请查看手机证书提示。':
  '还没看到新连接。若手机已超时，请检查当前地址、网络和防火墙。');
}
function render(s){
 if(s.waiting){show('join',true);show('pair',false);show('wait',true);set('verify',s.code);set('joinTitle','等待电脑确认');set('instructions',s.name+' · 核对码');return}
 show('join',false);show('workspace',true);
 const live=!!(s.connected||s.pin);
 const ca=s.enrollment;
 show('enroll',!!ca);show('trustHelp',!!ca);show('sendPanel',!ca);$('items').closest('section').hidden=!!ca;
 if(ca){
  set('caAddr',ca.url);set('caName',ca.name);set('caUntil',ca.validUntil);
  set('caStatus',ca.response?ca.response+(ca.downloads?'。请在接收设备上确认安装和信任。':'。等待下载。'):ca.downloads?'已收到下载请求，请在接收设备上确认。':
   ca.visits?'已收到设置页请求，等待下载。':'等待接收设备打开设置页…');
  set('caFp',ca.fingerprint.match(/../g).join(' '));qr(ca.url,'caQr');
  set('caTime',Math.floor(s.setupSeconds/60)+':'+String(s.setupSeconds%60).padStart(2,'0')+' 后关闭');
 }
 set('status',s.connected?'已授权 '+s.devices.length+' / '+s.capacity:s.pin?'等待连接':'未开启');$('status').classList.toggle('live',live);
 if(ca)set('status','证书设置中');
 if(!host)set('status','已连接');
 const folded=host&&s.inviteCollapsed&&s.devices.length<s.capacity;
 show('inviteHeader',!!s.pin||folded);
 set('foldInvite',folded?'展开':'收起');
 $('foldInvite').setAttribute('aria-expanded',String(!folded));
 show('foldHint',folded);
 if(folded){
  set('foldHint',s.pin?'当前配对码到期前仍可使用。':'邀请已失效，展开时重新生成。');
  if(!live)set('status','邀请已过期');
 }
 show('setup',!live&&!ca&&!folded);show('invite',!!s.pin&&!folded);show('active',s.connected);show('off',live||!!s.address||folded);
 set('off',!host?'断开本机':live?'结束共享':'关闭监听');
 if(host&&!ca)diagnostics(s);else show('diagnosis',false);
 if(s.pin&&!folded){
  set('addr',s.address);set('pin',s.pin);set('fp',s.fingerprint.match(/../g).join(' '));
  set('time',Math.floor(s.inviteSeconds/60)+':'+String(s.inviteSeconds%60).padStart(2,'0')+(s.connected?' 后换码':' 后过期'));
  show('renewRow',!s.connected);
  qr(s.address+'/#'+s.pin);
 }else if(host&&!ca&&lastQr){
  lastQr='';
  $('qr').getContext('2d').clearRect(0,0,$('qr').width,$('qr').height);
  for(const id of ['addr','pin','time','fp'])set(id,'');
 }
 renderDevices(s);renderQueue(s.requests||[]);
 if(s.connected){
  const full=s.devices.length>=s.capacity;
  set('peer',host?'已授权设备':'已连接主机');
  if(!host){
   set('hostName',s.hostName||'近传主机');
   set('hostIp',location.hostname);
   show('hostInfo',true);
  }
  show('inviteToggle',host&&!full&&(!folded||!!s.pin));
  set('inviteToggle',s.pin?'暂停配对':'添加设备');
  set('expiry',(full&&host?'名额已满，断开一台可继续扫码。':'')+'无收发时约 '+Math.ceil(s.seconds/60)+' 分钟后清空。');
 }
 renderIncoming(s.incoming||[]);
 recipients(s);controls();list(s.items);
}
async function poll(){
 if(stopped||!key)return;
 const rid=++revision;clearTimeout(pollTimer);
 try{
  const s=await api('state');
  if(rid!==revision||stopped)return;
  await seal.unlock(s,rid);
  if(rid!==revision||stopped)return;
  if(state?.generation && s.generation!==state.generation && !state.enrollment){
   current?.abort();closeSave?.();$('text').value='';toast('共享已结束，临时内容已清空');
  }
  failed=0;state=s;show('offline',false);render(s);
 }catch(e){
  if(rid!==revision||stopped)return;
  if(e.status===403){finish('连接已结束',host?'请在近传桌面窗口点击“打开网页版”。':'请重新扫描电脑上的二维码或刷新后输入配对码。');return}
  if(++failed>=3){
   list([]);$('text').value='';lastList='';show('workspace',false);show('join',false);$('dialog').close();action=null;
   if(!host)set('offline','共享已结束或网络中断。如电脑已结束共享，请关闭此页或重新扫码。');
  }
  show('offline',true);console.warn(e.message);
 }
 if(!stopped&&rid===revision)pollTimer=setTimeout(poll,failed>=3?8000:state?.connected?1600:1100);
}
async function networks(){
 try{
  const nets=await api('networks');
  $('net').replaceChildren(...nets.map(n=>new Option(n.name+' · '+n.ip,n.ip)));
  $('on').disabled=$('certificate').disabled=!nets.length;
  if(!nets.length)$('net').add(new Option('请连接 Wi-Fi 或有线局域网',''));
 }catch{toast('无法读取网卡，请刷新重试')}
}
$('refresh').onclick=networks;
async function configure(op,ip){
 const buttons=['certificate','on','pairedTrust','cancelTrust','refresh','net'].map($);
 buttons.forEach(b=>b.disabled=true);
 try{
  await run(op,ip);
 }finally{buttons.forEach(b=>b.disabled=false)}
}
$('on').onclick=()=>configure('on',$('net').value);
$('certificate').onclick=()=>configure('certificate',$('net').value);
$('cancelTrust').onclick=()=>configure('off');
$('pairedTrust').onclick=()=>configure('trust',state.enrollment.ip);
$('copy').onclick=()=>copy(state.address);
$('copySetup').onclick=()=>copy(state.enrollment.url);
$('mark').onclick=async()=>{if(await run('mark'))toast('已标记，现在请用手机扫码')};
$('copyLog').onclick=()=>copy(state.recent.slice().reverse().map(r=>r.time+' #'+r.connection+' '+r.stage).join('\n'));
$('renew').onclick=async()=>{
 $('renew').disabled=true;
 try{if(await run('renew',state.pin))toast('已重新计时 5 分钟，手机可以继续打开原链接')}
 finally{$('renew').disabled=false}
};
$('foldInvite').onclick=async()=>{
 $('foldInvite').disabled=true;
 try{await run(state.inviteCollapsed?'expand':'collapse')}
 finally{$('foldInvite').disabled=false}
};
$('inviteToggle').onclick=()=>run(state.pin?'pause':'invite');
$('off').onclick=()=>ask(host?'结束共享？':'断开本机？',host||state.devices.length===1?'将断开所有连接并清空共享区，请先保存需要的内容。':'你上传的内容会被移除，其他设备仍可继续传输。',host?'结束共享':'断开',async ok=>{
 if(ok){
  if(host)await run('off');
  else if(await api('leave').then(()=>true).catch(()=>false))finish('已断开连接','如需再次传输，请重新扫码。');
  else toast('未能联系电脑，请在电脑上结束共享');
 }
});
$('quit').onclick=()=>ask('退出近传？','将关闭程序并清空临时内容。','退出程序',async ok=>{
 if(ok)try{await api('quit');finish('已退出近传','现在可以关闭本页面。')}catch{toast('请关闭近传桌面窗口退出程序')}
});
async function join(){
 const btn=$('pair').querySelector('button');if(btn.disabled)return;
 show('joinError',false);btn.disabled=true;btn.textContent='正在申请…';
 try{
  const r=await api('join',$('code').value);
  key=r.token;
  if(r.seal!==1){await api('leave').catch(()=>{});key='';throw new Error('请升级主机')}
  saveKey(key);await poll()
 }catch(error){
  set('joinError',error.status||error.message.includes('Web Crypto')||error.message.includes('升级')?error.message:'连接失败，请检查网络后重试');show('joinError',true);
 }finally{btn.disabled=false;btn.textContent='申请连接'}
}
$('pair').onsubmit=e=>{e.preventDefault();join()};
function mode(file){
 show('drop',file);show('editor',!file);
 $('files').setAttribute('aria-pressed',file);$('words').setAttribute('aria-pressed',!file);
}
$('files').onclick=()=>mode(true);$('words').onclick=()=>mode(false);
$('sendText').onclick=async()=>{
 const t=$('text').value;
 if(!t.trim())return toast('请输入文字');
 if(new Blob([t]).size>16384)return toast('文字不能超过 16 KiB');
 if(busy||!selected.size)return;
 busy=true;controls();
 const task={gen:state.generation,targets:[...selected]};
 try{
  const {env}=await seal.create(task,'text',new TextEncoder().encode(t).length,t);
  if(task.gen!==state?.generation||stopped)throw new Error();
  if(await run('text','',JSON.stringify(env))){$('text').value='';toast('已加密发送')}
 }catch{toast('加密失败，请重新配对')}
 finally{busy=false;if(!stopped)controls()}
};
function metrics(speed,remaining){
 if(!speed)return '等待数据…';
 const rate=speed>=1e6?(speed/1e6).toFixed(1)+' MB/s':Math.round(speed/1000)+' KB/s';
 const seconds=Math.ceil(remaining/speed);
 return rate+' · 还需约 '+Math.floor(seconds/60)+':'+String(seconds%60).padStart(2,'0');
}
function renderIncoming(transfers){
 const area=$('incoming');
 area.replaceChildren();
 for(const item of transfers){
  const row=make('div','incoming'),bar=document.createElement('progress');
  bar.max=item.total;bar.value=item.bytes;bar.setAttribute('aria-label','接收进度');
  row.append(make('b','','接收自 '+item.sender+' · '+item.name),bar,
   make('small','',Math.floor(item.bytes*100/item.total)+'% · '+metrics(item.speed,item.total-item.bytes)));
  area.append(row);
 }
 area.hidden=!area.childElementCount;
}
function meter(title,total){
 set('filename',title);
 const bar=$('progress').querySelector('progress');
 let time=performance.now(),last=0,rate=0;
 return (bytes,phase='')=>{
  const now=performance.now(),elapsed=now-time;
  if(bytes<last||phase){time=now;last=bytes;rate=0}
  else if(elapsed>=175){
   const sample=1000*(bytes-last)/elapsed;
   rate=rate?rate*0.6+sample*0.4:sample;last=bytes;time=now;
  }
  bar.value=Math.min(99,Math.floor(100*bytes/Math.max(1,total)));
  set('bytes',bar.value+'% · '+size(bytes)+' / '+size(total));
  set('speed',phase||(bytes===total?'正在确认…':metrics(rate,total-bytes)));
 };
}
function beginTransfer(){
 busy=true;controls();show('progress',true);
 const controller=new AbortController();
 current=controller;
 return {gen:state.generation,signal:controller.signal,controller,targets:[...selected]};
}
function endTransfer(){
 current=null;busy=false;show('progress',false);controls();poll();
}
function ensureActive(task){
 if(task.signal.aborted||stopped||task.gen!==state?.generation)throw new Error('传输已取消');
}
async function retry(task,report,offset,attempt){
 ensureActive(task);
 if(attempt>8)throw new Error('网络长时间中断，请重新传输');
 report(offset,'连接中断 · 正在重试 '+attempt+'/8');
 const wait=Math.min(8000,500*2**attempt);
 for(let i=0;i<wait;i+=200){
  await new Promise(resolve=>setTimeout(resolve,200));
  ensureActive(task);
 }
}
function postPart(task,env,header,piece,offset,report){
 return new Promise((resolve,reject)=>{
  const xhr=new XMLHttpRequest();
  const abort=()=>xhr.abort();
  xhr.open('POST','/api/part');
  xhr.setRequestHeader('X-Session',key);
  xhr.setRequestHeader('X-Generation',task.gen);
  xhr.setRequestHeader('X-Seal',header);
  xhr.timeout=60000;
  xhr.setRequestHeader('X-Upload',env.id);
  xhr.setRequestHeader('X-Offset',String(offset));
  xhr.setRequestHeader('X-Total',String(env.size));
  xhr.upload.onprogress=e=>report(offset+Math.min(piece.byteLength-16,e.loaded));
  xhr.onload=()=>{
   if(xhr.status===423)return resolve(false);
   if(xhr.status!==200)return reject(new Error(xhr.responseText||'传输失败'));
   let ack;
   try{ack=JSON.parse(xhr.responseText)}catch{return resolve(false)}
   if(ack.next!==offset+piece.byteLength-16)return reject(new Error('续传位置不匹配'));
   resolve(true);
  };
  xhr.onerror=xhr.ontimeout=()=>resolve(false);
  xhr.onabort=()=>reject(new Error('传输已取消'));
  xhr.onloadend=()=>task.signal.removeEventListener('abort',abort);
  task.signal.addEventListener('abort',abort);
  xhr.send(piece);
 });
}
async function upload(file,index,task){
 const report=meter(index+' · '+file.name,file.size);
 report(0);ensureActive(task);
 const step=state.partSize;
 const {env,content}=await seal.create(task,'file',file.size,file.name);
 const header=seal.b64(new TextEncoder().encode(JSON.stringify(env)));
 try{
  for(let offset=0;offset<Math.max(1,file.size);offset+=step){
   ensureActive(task);
   const data=await file.slice(offset,offset+step).arrayBuffer();
   const piece=await seal.block(content,1+offset/step,data,true);
   for(let attempt=1;;attempt++){
    ensureActive(task);
    if(await postPart(task,env,header,piece,offset,report))break;
    await retry(task,report,offset,attempt);
   }
   report(offset+data.byteLength);
  }
 }catch(e){
  if(state?.generation===task.gen&&!stopped)api('abort',env.id).catch(()=>{});
  throw e;
 }
}
async function send(files){
 if(busy||$('drop').disabled||!files.length)return;
 const limit=sendLimit();
 if(files.some(f=>f.size>limit)){
  return toast(limit<seal.fileLimit?'主机或所选收件人仅支持 4 GiB，请升级近传':'单个文件不能超过 '+size(limit));
 }
 const task=beginTransfer();
 let n=0;
 try{
  for(const f of files){await upload(f,(n+1)+'/'+files.length,task);n++}
  toast(n+' 个文件已加入共享区');
 }catch(e){toast((n?'已发送 '+n+' 个。':'')+e.message)}
 finally{endTransfer()}
}
function mobileSave(){return ['iPhone','iPad','Android','AndroidTablet'].includes(deviceType())}
// Only inert, commonly supported media formats are previewed; never HTML or SVG.
function saveMime(name){
 const ext=name.split('.').pop().toLowerCase();
 const types={jpg:'image/jpeg',jpeg:'image/jpeg',png:'image/png',gif:'image/gif',webp:'image/webp',heic:'image/heic',heif:'image/heif',mp4:'video/mp4',mov:'video/quicktime',m4v:'video/mp4'};
 return Object.hasOwn(types,ext)?types[ext]:'application/octet-stream';
}
function downloadBlob(url,name){
 const link=document.createElement('a');link.href=url;link.download=name;
 document.body.append(link);link.click();link.remove();
}
function canShareFile(file){
 try{return typeof navigator.share==='function'&&navigator.canShare?.({files:[file]})===true}catch{return false}
}
async function albumPng(blob,name){
 if(blob.size>32*1024*1024)throw new Error('图片超过 32 MiB，请保存原文件后在其他应用中转换。');
 const url=URL.createObjectURL(blob),image=document.createElement('img');
 try{
  image.src=url;await image.decode();
  if(!image.naturalWidth||!image.naturalHeight||image.naturalWidth*image.naturalHeight>16000000)throw new Error('图片尺寸过大或无法读取，请保存原文件。');
  const canvas=document.createElement('canvas');canvas.width=image.naturalWidth;canvas.height=image.naturalHeight;
  const context=canvas.getContext('2d');if(!context)throw new Error('当前浏览器无法转换图片，请保存原文件。');
  context.drawImage(image,0,0);
  const png=await new Promise(resolve=>canvas.toBlob(resolve,'image/png'));
  canvas.width=canvas.height=0;
  if(!png)throw new Error('图片转换失败，请保存原文件。');
  return new File([png],name.replace(/\.[^.]+$/,'')+'.png',{type:'image/png'});
 }finally{image.src='';URL.revokeObjectURL(url)}
}
let closeSave=null;
function offerSave(blob,name){
 closeSave?.();
 const url=URL.createObjectURL(blob),file=new File([blob],name,{type:blob.type});
 const dialog=make('dialog','save-dialog'),title=make('h2','','选择保存或转发'),hint=make('p');
 title.id='saveTitle';dialog.setAttribute('aria-labelledby',title.id);
 const media=/^(image|video)\//.test(blob.type);
 hint.textContent='保存到文件和转发保留原格式。存入相册需要系统确认；网页不能指定系统菜单的目标。';
 dialog.append(title,make('b','save-name',name),hint);
 const status=make('p');status.setAttribute('role','status');
 const buttons=[];let disposed=false,working=false,preview,converted,convertedUrl;
 const lock=value=>{working=value;for(const button of buttons)button.disabled=value};
 const button=(cls,label,click)=>{const b=make('button',cls,label);b.onclick=()=>{if(!working&&!disposed)return click(b)};buttons.push(b);dialog.append(b);return b};
 const showPreview=message=>{if(preview)preview.hidden=false;status.textContent=message};
 const shareFile=async(target,purpose)=>{
  lock(true);status.textContent='正在打开系统菜单…';
  try{await navigator.share({files:[target]});status.textContent=purpose==='album'?'请在系统菜单中选择“存储图像／视频”。返回此页不代表已存入相册。':'已交给系统，请在所选应用中确认；返回此页不代表转发成功。'}
  catch(e){status.textContent=e.name==='AbortError'?'已取消，可重新选择保存或转发。':'无法打开系统菜单，请使用预览长按保存，或保存到文件。'}
  finally{lock(false)}
 };
 if(media)button('primary','保存到相册',()=>{
  if(canShareFile(file))return shareFile(file,'album');
  showPreview('当前浏览器不能分享此文件。图片可尝试长按预览，选择“存储到照片”；视频可查看播放菜单，或保存到文件。');
 });
 button(media?'soft':'primary','保存到文件',()=>{
  downloadBlob(url,name);status.textContent='已请求下载原文件。iPhone 请在浏览器下载列表中选择存储位置，或到“文件”中查找；安卓请查看下载目录。';
 });
 const forward=button('soft','转发到其他应用',()=>shareFile(file,'forward'));
 if(!canShareFile(file)){forward.disabled=true;buttons.splice(buttons.indexOf(forward),1);hint.textContent+=' 当前浏览器不支持原文件转发。'}
 if(blob.type==='image/webp'){
  button('soft','相册不支持 WebP？转为 PNG（静态）',async b=>{
   if(converted){
    if(canShareFile(converted))return shareFile(converted,'album');
    preview.src=convertedUrl;showPreview('请长按 PNG 预览，选择“存储到照片”。也可下载 PNG 后从“文件”中打开保存。');return;
   }
   lock(true);b.textContent='正在转换图片…';
   status.textContent='仅转换当前静态画面，动画和部分元数据不会保留；原始 WebP 不变。';
   try{
    const result=await albumPng(blob,name);if(disposed)return;
    converted=result;convertedUrl=URL.createObjectURL(result);preview.src=convertedUrl;preview.hidden=false;
    b.textContent='继续保存 PNG 到相册';
    status.textContent='PNG 已准备好，请再次点击上方按钮打开系统菜单，或长按预览保存。原文件保存和转发仍使用 WebP。';
    const pngDownload=button('soft','保存 PNG 到文件',()=>{downloadBlob(convertedUrl,converted.name);status.textContent='已请求下载 PNG 副本。'});
    dialog.insertBefore(pngDownload,status);
   }catch(e){b.textContent='重试转换 PNG（静态）';status.textContent=e.message||'转换失败，请保存原文件。'}
   finally{lock(false)}
  });
 }
 if(media){
  preview=document.createElement(blob.type.startsWith('image/')?'img':'video');
  preview.src=url;preview.className='save-preview';
  if(blob.type.startsWith('image/'))preview.alt=name;else{preview.controls=true;preview.playsInline=true;preview.preload='metadata'}
  preview.hidden=true;
  button('plain','预览原文件',()=>{preview.src=url;preview.hidden=false;status.textContent='图片可尝试长按存储到照片；不支持的格式请保存到文件。'});
  dialog.append(preview);
 }
 const close=make('button','plain','完成');close.onclick=()=>dialog.close();
 dialog.append(status,close);document.body.append(dialog);
 const cleanup=()=>{if(disposed)return;disposed=true;if(preview){if(preview.tagName==='VIDEO')preview.pause();preview.removeAttribute('src')}dialog.remove();URL.revokeObjectURL(url);if(convertedUrl)URL.revokeObjectURL(convertedUrl);if(closeSave===cleanup)closeSave=null};
 closeSave=cleanup;dialog.onclose=cleanup;dialog.showModal();
}
window.addEventListener('pagehide',()=>closeSave?.());
// Preserve a partially received ciphertext block on reconnect. Only authenticated
// plaintext is passed to the user's file or to the browser download manager.
async function download(item){
 if(busy)return toast('请等待当前传输完成');
 let handle;
 const step=state.partSize;
 if(item.size>step&&typeof window.showSaveFilePicker==='function'){
  try{handle=await window.showSaveFilePicker({suggestedName:item.name})}
  catch(e){if(e.name==='AbortError')return}
 }
 if(busy||!state?.items.some(i=>i.id===item.id))return;
 const task=beginTransfer(),report=meter('保存 · '+item.name,item.size);
 const total=item.size+16*Math.max(1,Math.ceil(item.size/step));
 let out,offset=0,written=0,attempt=0,used=0;
 let block=new Uint8Array(Math.min(step+16,total));
 const blobs=[];
 try{
  report(0);
  if(handle)out=await handle.createWritable();
  while(offset<total){
   ensureActive(task);
   const headers={'X-Generation':task.gen};
   if(offset)headers['X-Offset']=String(offset);
   const res=await fetch('/api/download',{method:'POST',headers,signal:task.signal,
    body:new URLSearchParams({session:key,id:item.id})}).catch(()=>null);
   if(!res){await retry(task,report,written,++attempt);continue}
   if(!res.ok)throw new Error('文件已撤回或共享已结束');
   if(Number(res.headers.get('Content-Length'))!==total-offset ||
      (offset&&(res.status!==206||res.headers.get('Content-Range')!=='bytes '+offset+'-'+(total-1)+'/'+total))){
    throw new Error('续传位置不匹配');
   }
   const reader=res.body.getReader();
   while(offset<total){
    const chunk=await reader.read().catch(()=>null);
    if(!chunk||chunk.done)break;
    ensureActive(task);
    const data=chunk.value;
    if(data.byteLength>total-offset)throw new Error('文件长度不匹配');
    for(let start=0;start<data.byteLength;){
     const count=Math.min(data.byteLength-start,block.length-used);
     block.set(data.subarray(start,start+count),used);
     start+=count;offset+=count;used+=count;attempt=0;
     if(used===block.length){
      const clear=await seal.block(item.content,1+written/step,block,false);
      ensureActive(task);
      if(out)await out.write(new Uint8Array(clear));else blobs.push(new Blob([clear]));
      written+=clear.byteLength;used=0;report(written);
      block=new Uint8Array(Math.min(step+16,total-offset));
     }
    }
   }
   if(offset<total)await retry(task,report,written,++attempt);
  }
  ensureActive(task);
  if(out){await out.close();toast('已保存文件')}
  else{
   const blob=new Blob(blobs,{type:saveMime(item.name)});
   if(mobileSave())offerSave(blob,item.name);
   else{
    const url=URL.createObjectURL(blob);downloadBlob(url,item.name);
    setTimeout(()=>URL.revokeObjectURL(url),60000);
   }
  }
 }catch(e){
  task.controller.abort();
  if(out)await out.abort().catch(()=>{});
  toast(e.name==='OperationError'?'文件校验失败，已停止保存':e.message);
 }finally{endTransfer()}
}
$('cancel').onclick=()=>current?.abort();
$('drop').onclick=()=>$('picker').click();
$('picker').onchange=e=>{send(Array.from(e.target.files));e.target.value=''};
document.ondragover=e=>{e.preventDefault();if(!$('drop').disabled)$('drop').classList.add('drag')};
document.ondragleave=()=>$('drop').classList.remove('drag');
document.ondrop=e=>{e.preventDefault();$('drop').classList.remove('drag');if(!$('dialog').open)send(Array.from(e.dataTransfer.files))};
const initialTimings=host?{}:pageTimings();
set('role',host?'本机管理 · '+document.querySelector('meta[name="version"]').content:'局域网直连');
show('boot',false);
if(host){
 show('quit',true);
 if(!key)finish('需要本机管理地址','请在近传桌面窗口点击“打开网页版”。');
 else{networks();poll()}
}else{
 $('role').prepend(icon('lock'));
 window.addEventListener('hashchange',()=>{
  if(!key && /^#\d{6}$/.test(location.hash))location.reload();
 });
 if(/^\d{6}$/.test(fragment)){
  key='';saveKey('');$('code').value=fragment;show('join',true);join();
 }else if(key){
  api('leave').catch(()=>{}).finally(()=>finish('需要重新配对','页面已刷新，临时密钥已清除。请重新扫码。'));
 }else {
  show('join',true);
  fetch('/ready',{method:'POST',headers:initialTimings}).catch(()=>{});
 }
}
