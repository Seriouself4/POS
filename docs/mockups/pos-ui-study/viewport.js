const viewport = document.querySelector('#viewport');
const scale = document.querySelector('#scale');
for (const value of ['1920×1080','1366×768','1280×800','1280×720','1024×768']) viewport.add(new Option(value,value));
for (const value of [100,110,120,130,140,150]) scale.add(new Option(value+'%',value));
function applyViewport(){
  const [w,h]=viewport.value.split('×');
  document.documentElement.style.setProperty('--viewport',w+'px');
  document.documentElement.style.setProperty('--height',h+'px');
  document.documentElement.style.setProperty('--scale',Number(scale.value)/100);
}
viewport.addEventListener('change',applyViewport);
scale.addEventListener('change',applyViewport);
document.querySelector('#reset').onclick=()=>{viewport.selectedIndex=0;scale.selectedIndex=0;applyViewport();};
const settings=new URLSearchParams(location.search);
if(Array.from(viewport.options).some(option=>option.value===settings.get('viewport'))) viewport.value=settings.get('viewport');
if(Array.from(scale.options).some(option=>option.value===settings.get('scale'))) scale.value=settings.get('scale');
applyViewport();
function copyText(text){
  const input=document.createElement('textarea');
  input.value=text;document.body.append(input);input.select();
  try{document.execCommand('copy');}finally{input.remove();}
}
