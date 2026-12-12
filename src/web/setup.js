const picker=document.querySelector('nav');
const systems=picker.querySelectorAll('button');
function choose(system){
  for(const button of systems){
    const id=button.getAttribute('aria-controls');
    button.setAttribute('aria-pressed',String(id===system));
    document.getElementById(id).hidden=id!==system;
  }
  document.getElementById('desktop').hidden=system==='ios';
}
for(const button of systems)button.onclick=()=>choose(button.getAttribute('aria-controls'));
const ua=navigator.userAgent;
const mac=/Macintosh|Mac OS X/.test(ua);
const ios=/iPhone|iPad|iPod/.test(ua)||(mac && navigator.maxTouchPoints>1);
choose(ios?'ios':/Windows NT/.test(ua)?'windows':mac?'mac':'ios');
picker.hidden=false;

const field=document.getElementById('profileUrl'),copy=document.getElementById('copyUrl');
const note=document.getElementById('copyNote');
if(/CriOS|MicroMessenger|FxiOS|EdgiOS/i.test(navigator.userAgent)){
  document.getElementById('switchBrowser').open=true;
  document.getElementById('direct').hidden=true;
}
function selectAddress(){
  field.focus();
  field.select();
  field.setSelectionRange(0,field.value.length);
}
field.addEventListener('click',selectAddress);
copy.hidden=false;
copy.addEventListener('click',async()=>{
  let ok=false;
  if(window.isSecureContext && navigator.clipboard){
    try{await navigator.clipboard.writeText(field.value);ok=true}catch{}
  }
  if(!ok){
    selectAddress();
    try{ok=document.execCommand('copy')}catch{}
  }
  if(ok)field.blur();
  note.textContent=ok?'已复制。打开 Safari，长按地址栏，点「粘贴并前往」(Paste and Go)。':'请长按上方地址，点「全选 → 拷贝」，再到 Safari 粘贴并前往。';
});
