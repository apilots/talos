// These are child sessions of one ordinary/project session, never personal Agents.
function workersFor(c) {
  if(!c||c.team!=null||c.fresh)return [];
  if(c.id===2)return [
    {name:'移动端回归',glyph:'Smartphone',state:c.decision?'已中断':'运行中',time:'1 分 26 秒',
      prompt:'验证小屏和横屏下的导航栏布局。',
      steps:[['检查测试配置','playwright.config.ts','已加载 mobile 配置。'],['运行回归测试',reviewCommand,c.decision?'已中断 · 8 项通过，4 项未运行。':'8 / 12 项通过 · 正在检查横屏布局…']]},
    {name:'布局复核',glyph:'CodeXml',state:'已完成',time:'2 分钟前',
      prompt:'复核窄屏下按钮间距的修改。',
      steps:[['查看样式改动','git diff -- src/ui/navigation.css','gap: clamp(6px, 2vw, 16px);'],['核对 320 px 布局','navigation.spec.ts','右侧按钮未超出屏幕。']]},
    {name:'构建日志分析',glyph:'FileSearch',state:'已完成',time:'4 分钟前',
      prompt:'定位构建中首个失败的断言。',
      steps:[['读取日志','build.log · 第 62 行','导航栏宽度超出容器 8 px。']]}
  ];
  if(c.id===1)return [{name:'首屏资源分析',glyph:'FileSearch',state:'已完成',time:'刚刚',prompt:'找出首屏额外加载的脚本。',steps:[['构建分析','pnpm build --mode analyze','兼容脚本增加了 86 kB。']]}];
  return [];
}
const taskIndices=(data,c)=>data.tasks.flatMap((t,i)=>!t.ended&&t.chat===c.id?[i]:[]);
function taskLink(data,c){
  if(!c||c.fresh||c.team!=null)return '';
  const count=workersFor(c).filter(w=>w.state==='运行中').length;
  const tasks=taskIndices(data,c);
  if(!tasks.length&&!count)return '';
  const pill=(action,symbol,label)=>`<button aria-expanded="false" class="runPill" data-do="${action}"><span>${icon(symbol,16)}${label}</span></button>`;
  const task=data.tasks[tasks[0]];
  return `<div class="runTray">
    ${count?pill('workers','Bot',count+' 个子代理'):''}
    ${task?pill(tasks.length>1?'loops':'taskInfo:'+tasks[0],taskSymbol(task),
      tasks.length>1?tasks.length+' 个 Loop':task.kind+' · '+(task.kind==='Loop'?'已安排':task.state)):''}
  </div>`;
}
function workerList(c){
  const rows=workersFor(c);
  return ['运行中','已完成','失败','已中断'].map(state=>{
    const items=rows.map((w,i)=>w.state!==state?'':`<button class="worker" data-do="worker:${i}">
      ${glyph(w.glyph)}<span>${w.name}</span><small>${w.time}</small>${state==='运行中'?'<i class="busy"></i>':''}${icon('ChevronRight',15)}</button>`).join('');
    return items?`<h3>${state}</h3>${items}`:'';
  }).join('');
}
function workerDetail(c,i,computer) {
  const w=workersFor(c)[i];
  return `<div class="workerMeta">${glyph(w.glyph)}<div><b>${w.name}</b><small>${w.state} · ${w.time} · ${computer}</small></div></div>
    <p class="description">${w.prompt}</p>
    <div class="steps">${w.steps.map(([title,cmd,out],j)=>`<details class="step" ${j===w.steps.length-1?'open':''}>
      <summary>${icon(j?'Terminal':'FileSearch',15)}<span>${title}</span>${icon('ChevronRight',14)}</summary>
      <code>${esc(cmd)}</code><p>${esc(out)}</p></details>`).join('')}</div>`;
}

// Maintain a single anchored popover so the conversation and draft remain mounted.
function executionPanel(shell,context){
  const $=selector=>shell.querySelector(selector);
  const popup=()=>$('.runPopup');
  let owner='';
  function dismiss(restore=true){
    popup()?.remove();
    const trigger=$('.runPill[aria-expanded=true]');
    trigger?.setAttribute('aria-expanded','false');
    if(restore)trigger?.focus({preventScroll:true});
    owner='';
  }
  function fit(){
    if(!popup())return;
    const available=$('.runTray').offsetTop-10;
    popup().style.maxHeight=Math.max(100,available)+'px';
  }
  function show(action,returning=false){
    const {chat,data,computer}=context();
    const tray=$('.runTray');
    if(!tray||!chat)return;
    const [type,id]=action.split(':'), i=Number(id);
    const trigger=tray.querySelector(`.runPill[data-do="${action}"]`);
    if(trigger&&!returning){
      if(owner===action)return dismiss();
      dismiss(false);
      owner=action;
      trigger.setAttribute('aria-expanded','true');
    }
    popup()?.remove();
    let head='',body='',back='';
    if(type==='workers'){
      head='子代理';
      body=workerList(chat);
    }else if(type==='worker'){
      head='执行详情';back='workers';
      body=workerDetail(chat,i,computer);
    }else if(type==='loops'){
      head='循环任务';
      body=taskIndices(data,chat).map(j=>`<button class="worker" data-do="taskInfo:${j}">${glyph('Repeat2')}<span>${esc(data.tasks[j].name)}</span>${icon('ChevronRight',15)}</button>`).join('');
    }else{
      const t=data.tasks[i];
      if(!t||t.ended||t.chat!==chat.id)return dismiss();
      if(type==='stopLoop'){
        head='停止循环？';back='taskInfo:'+i;
        body=`<p class="description">停止后不再安排下一轮，当前执行不受影响。</p>
          <button class="primary" data-do="confirmStop:${i}">停止循环</button>`;
      }else{
        head=t.name;
        if(owner==='loops')back='loops';
        body=taskActions(t,i,computer,true);
      }
    }
    tray.insertAdjacentHTML('beforeend',`<div class="runPopup" role="dialog" aria-label="${esc(head)}">
      <div class="popupHead">${back?btn('returnRun:'+back,'ChevronLeft','返回','plain',21):''}
        <b>${esc(head)}</b>${btn('dismissRun','X','关闭','plain',17)}</div>${body}</div>`);
    fit();
    popup().querySelector('button')?.focus({preventScroll:true});
  }
  function refresh(){
    dismiss(false);
    const {chat,data}=context();
    const tray=$('.runTray');
    if(tray)tray.outerHTML=taskLink(data,chat);
  }
  const observer=new ResizeObserver(fit);
  observer.observe($('.app'));
  shell.addEventListener('click',e=>{
    if(!popup()||e.target.closest('.runTray'))return;
    dismiss(false);
    if(e.target.closest('.transcript')){
      e.preventDefault();
      e.stopPropagation();
    }
  },true);
  return {dismiss,show,refresh,open:()=>!!popup()};
}
