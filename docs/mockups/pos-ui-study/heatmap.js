const rows = [
  ['V-101','011','Venta','Norte',0,10,'10:05:10',2,88000,'Exacta','2 líneas','2026-01-05'],
  ['V-102','092','Venta','Centro',3,11,'11:20:45',3,175000,'Exacta','3 líneas','2026-11-26'],
  ['V-001','104','Venta','Centro',0,10,'10:15:30',2,125000,'Exacta','2 líneas, efectivo y tarjeta'],
  ['V-002','105','Venta','Centro',0,10,'10:15:30',1,62000,'Exacta','1 línea'],
  ['V-003','104','Venta','Norte',0,10,'10:45:18',3,180000,'Exacta','3 líneas'],
  ['AP-003','81','Liquidación de apartado','Centro',1,12,'12:04:00',2,110000,'Exacta','Liquidado'],
  ['V-004','106','Venta','Centro',2,14,'14:22:11',4,206000,'Exacta','4 líneas'],
  ['AJ-001','106','Ajuste por cambio','Centro',2,14,'14:25:11',-1,-22000,'Exacta','Vinculado a V-004'],
  ['AR-001','45','Venta histórica','Norte',3,11,'11 h aprox.',2,90000,'Aproximada','Archivo'],
  ['AJ-002','—','Ajuste por cambio','Norte',4,16,'16:05:32',0,-8000,'Exacta','Sin venta vinculada'],
  ['V-005','108','Venta','Centro',5,18,'18:01:52',5,290000,'Exacta','5 líneas'],
  ['V-006','109','Venta','Norte',5,18,'18:51:22',2,125000,'Exacta','2 líneas'],
  ['V-007','110','Venta','Centro',6,13,'13:17:20',1,48000,'Exacta','1 línea'],
  ['AR-002','46','Venta histórica','Centro',6,null,'—',1,55000,'Sin hora','Archivo'],
  ['V-103','113','Venta','Centro',0,10,'10:14:00',1,65000,'Exacta','1 línea','2026-12-21'],
  ['V-104','115','Venta','Norte',0,10,'10:40:45',2,91000,'Exacta','2 líneas','2026-12-28']
].map(([id,folio,type,store,day,hour,time,units,cents,precision,note,localDate])=>({id,folio,type,store,day,hour,time,units,cents,precision,note,localDate}));
const $=id=>document.getElementById(id);
const modern=document.body.classList.contains('b');
const days=['Lun','Mar','Mié','Jue','Vie','Sáb','Dom'];
const definitions=[['ventas','Número de ventas'],['ingresos','Ingresos'],['prendas','Prendas vendidas']];
let metric='ventas', selected=null, filtered=[], hours=[], cells=[];
const cash=new Intl.NumberFormat('es-MX',{style:'currency',currency:'MXN',minimumFractionDigits:2});
const money=cents=>cash.format(cents/100);
function aggregate(list,key){
  return list.reduce((sum,r)=>sum+(key==='ventas'?(r.type==='Ajuste por cambio'?0:1):key==='ingresos'?r.cents:r.units),0);
}
const format=(value,key=metric)=>key==='ingresos'?money(value):String(value);
function description(list){
  return definitions.map(([key,label])=>label+': '+format(aggregate(list,key),key)).join(' · ');
}
function date(row){return row.localDate || '2026-12-'+String(row.day+7).padStart(2,'0');}
function table(list,detail=false){
  if(!list.length) return '<p class="note">No hay transacciones en esta selección.</p>';
  if(detail && modern) return list.map(r=>'<div style="border-top:1px solid var(--border);padding:.65rem 0"><strong>'+r.id+' · '+r.folio+'</strong> <span class="badge">'+r.store+'</span><p>'+r.type+' · '+money(r.cents)+'</p><p class="subtle">'+date(r)+' '+r.time+' · '+r.precision+' · '+r.units+' prendas</p><p class="note">'+r.note+'</p></div>').join('');
  const headings=['ID / Folio' ,'Origen','Tienda','Fecha / hora','Prendas','Importe','Detalle'];
  return '<table><thead><tr>'+headings.map(h=>'<th>'+h+'</th>').join('')+'</tr></thead><tbody>'+list.map(r=>'<tr><td>'+r.id+' / '+r.folio+'</td><td>'+r.type+'</td><td>'+r.store+'</td><td>'+date(r)+' '+r.time+(r.precision==='Exacta'?' −06:00':'')+'<br><span class="subtle">'+r.precision+'</span></td><td class="num">'+r.units+'</td><td class="num">'+money(r.cents)+'</td><td>'+r.note+'</td></tr>').join('')+'</tbody></table>';
}
function download(list,name){
  const header=['id','folio','origen','tienda','fecha_local','hora_local','offset','precision','prendas_netas','ingresos_centavos','detalle'];
  const lines=list.map(r=>[r.id,r.folio,r.type,r.store,date(r),r.time,r.precision==='Exacta'?'-06:00':'',r.precision,r.units,r.cents,r.note]);
  const csv=[header,...lines].map(line=>line.map(v=>'"'+String(v).replaceAll('"','""')+'"').join(',')).join('\r\n');
  const url=URL.createObjectURL(new Blob(['\ufeff'+csv],{type:'text/csv;charset=utf-8'}));
  const link=document.createElement('a');link.href=url;link.download=name+'.csv';link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
}
function covered(day){return $('period').value!=='monday'||day===0;}
function scoped(){
  const period=$('period').value;
  const within = r => period==='year' || (period==='month' && date(r).startsWith('2026-12-')) ||
    (!r.localDate && period!=='empty' && covered(r.day));
  return rows.filter(r=>within(r)&&($('store').value==='all'||r.store===$('store').value)&&($('archive').checked||r.precision!=='Aproximada'));
}
function bucket(day,hour){return filtered.filter(r=>r.day===day&&r.hour===hour);}
const tip=document.createElement('aside');
tip.className='cell-tooltip';
tip.hidden=true;
tip.setAttribute('aria-hidden','true');
if(modern)document.body.append(tip);
function hideTip(){tip.hidden=true;}
document.addEventListener('scroll',hideTip,true);
window.addEventListener('resize',hideTip);
function setReadout(cell){
  const {day,hour,list,out}=cell;
  $('readout').innerHTML='<strong>'+days[day]+' · '+String(hour).padStart(2,'0')+':00–'+String(hour).padStart(2,'0')+':59</strong><span>'+(out?'Fuera del periodo seleccionado':description(list)+' · '+list.filter(r=>r.precision==='Aproximada').length+' aproximadas')+'</span>';
}
function preview(cell){
  setReadout(cell);
  if(!modern)return;
  tip.replaceChildren(...Array.from($('readout').children,node=>node.cloneNode(true)));
  tip.hidden=false;
  const rect=cell.button.getBoundingClientRect();
  tip.style.left=Math.max(8,Math.min(innerWidth-tip.offsetWidth-8,rect.left))+'px';
  tip.style.top=(rect.bottom+tip.offsetHeight+12<innerHeight?rect.bottom+6:Math.max(8,rect.top-tip.offsetHeight-6))+'px';
}
function choose(cell){
  hideTip();
  selected=cell;
  cells.forEach(c=>c.button.setAttribute('aria-selected',String(c===cell)));
  setReadout(cell);
  showDetail(days[cell.day]+' · '+String(cell.hour).padStart(2,'0')+':00',cell.list,cell.out?'Fuera del periodo seleccionado':'');
}
function showDetail(title,list,state=''){
  $('drawer').hidden=false;
  $('detailHeading').textContent=title;
  $('detailSummary').textContent=state||description(list);
  $('detailTable').innerHTML=table(list,true);
  $('detailCSV').onclick=()=>download(list,'seleccion');
  $('detailCopy').onclick=()=>copyText(title+' · '+description(list));
}
function axis(value,extra=''){
  const el=document.createElement('div');el.className='axis '+extra;el.textContent=value;return el;
}
function render(){
  hideTip();
  filtered=scoped();selected=null;cells=[];
  $('metrics').replaceChildren(...definitions.map(([key,label])=>{
    const b=document.createElement('button');b.innerHTML='<span>'+label+'</span><strong>'+format(aggregate(filtered,key),key)+'</strong>';b.setAttribute('aria-pressed',String(metric===key));
    b.onclick=()=>{metric=key;render();$('metrics').children[definitions.findIndex(d=>d[0]===key)].focus();};return b;
  }));
  const bucketed=filtered.filter(r=>r.hour!==null);
  const activeHours=bucketed.map(r=>r.hour);
  const start=$('hours').value==='all'?0:activeHours.length?Math.min(...activeHours):8;
  const end=$('hours').value==='all'?23:activeHours.length?Math.max(...activeHours):20;
  hours=Array.from({length:end-start+1},(_,i)=>i+start);
  const matrix=$('matrix');matrix.replaceChildren();matrix.style.gridTemplateColumns='4rem repeat('+hours.length+',minmax(4.25rem,1fr))'+(modern?' minmax(5rem,1fr)':'');
  matrix.append(axis('Día / h'),...hours.map(h=>axis(String(h).padStart(2,'0'))));if(modern)matrix.append(axis('Total'));
  const max=Math.max(0,...days.flatMap((_,d)=>hours.map(h=>Math.abs(aggregate(bucket(d,h),metric)))));
  days.forEach((day,d)=>{
    matrix.append(axis(day,'day'));
    hours.forEach((hour,i)=>{
      const list=bucket(d,hour),out=!covered(d),value=aggregate(list,metric);
      const button=document.createElement('button');button.className='cell '+(out?'out':value===0?'zero':value<0?'negative':'active');button.setAttribute('role','gridcell');button.setAttribute('aria-selected','false');
      button.tabIndex=d===0&&i===0?0:-1;
      button.textContent=out?'—':value===0&&metric==='ingresos'?'$0':format(value);
      if(list.some(r=>r.precision==='Aproximada')){const mark=document.createElement('sup');mark.textContent='*';button.append(mark);}
      if(!out&&value>0){const level=max?value/max:0;button.style.background=level>0.66?'#14675c':level>0.33?'#78b7a6':'#d4ebe4';button.style.color=level>0.66?'white':'#173f37';}
      button.setAttribute('aria-label',day+' '+hour+' horas: '+(out?'fuera del periodo':description(list)+' · '+list.filter(r=>r.precision==='Aproximada').length+' aproximadas'));
      if(!modern)button.title=button.getAttribute('aria-label');
      const cell={day:d,hour,list,out,button};cells.push(cell);
      button.addEventListener('mouseenter',()=>preview(cell));
      button.addEventListener('mouseleave',hideTip);
      button.addEventListener('blur',hideTip);
      button.addEventListener('focus',()=>{cells.forEach(c=>c.button.tabIndex=c===cell?0:-1);preview(cell);});
      button.addEventListener('click',()=>choose(cell));
      button.addEventListener('keydown',event=>{
        if(event.key==='Escape'){hideTip();return;}
        const moves={ArrowRight:[0,1],ArrowLeft:[0,-1],ArrowDown:[1,0],ArrowUp:[-1,0]};
        if(!moves[event.key])return;
        event.preventDefault();const [dy,dx]=moves[event.key];cells.find(c=>c.day===d+dy&&c.hour===hour+dx)?.button.focus();
      });
      matrix.append(button);
    });
    if(modern)matrix.append(axis(covered(d)?format(aggregate(bucketed.filter(r=>r.day===d),metric)):'—'));
  });
  if(modern){matrix.append(axis('Total','day'));hours.forEach(h=>matrix.append(axis(format(aggregate(bucketed.filter(r=>r.hour===h),metric)))));matrix.append(axis(format(aggregate(bucketed,metric))));}
  $('legend').innerHTML='<span><i class="swatch" style="background:#fafaf9"></i> Cero</span><span><i class="swatch" style="background:#d4ebe4"></i> Bajo</span><span><i class="swatch" style="background:#78b7a6"></i> Medio</span><span><i class="swatch" style="background:#14675c"></i> Alto ('+format(max)+')</span><span><i class="swatch" style="background:#fbe2d5"></i> Negativo</span><span><i class="swatch" style="background:repeating-linear-gradient(135deg,#e7e5e4,#e7e5e4 5px,#d6d3d1 5px,#d6d3d1 7px)"></i> — Fuera del periodo</span>';
  const approx=filtered.filter(r=>r.precision==='Aproximada').length;
  if(approx)$('legend').insertAdjacentHTML('beforeend','<span class="approx">* '+approx+(approx===1?' registro histórico':' registros históricos')+' con hora aproximada</span>');
  $('saleTable').innerHTML=table(filtered);$('total').textContent=description(filtered)+' · '+filtered.length+' registros';
  const missing=filtered.filter(r=>r.hour===null);
  $('missing').textContent='Sin hora registrada ('+missing.length+')';$('missing').onclick=()=>showDetail('Sin hora registrada',missing);
  $('readout').textContent='Mapa: '+description(bucketed)+' · Sin hora: '+description(missing);
  $('drawer').hidden=!modern;
  showDetail('Seleccione una celda',[]);if(!modern)$('drawer').hidden=true;
  $('csv').onclick=()=>download(filtered,'por-venta');
}
$('close').onclick=()=>{if(modern){showDetail('Seleccione una celda',[]);}else $('drawer').hidden=true;selected?.button.focus();};
$('role').onchange=()=>{const restricted=$('role').value==='Cajero';$('store').disabled=restricted;$('store').value=restricted?'Centro':'all';render();};
for(const id of ['store','period','archive','hours'])$(id).addEventListener('change',render);
render();
