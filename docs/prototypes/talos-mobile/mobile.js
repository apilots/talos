const logo = '../../../talos-app/shared/app-icons/portrait-light/source.jpg';
const endpoint = 'connections.talos.love';
const hosts = ['MacBook Pro', 'Mac mini', 'Studio PC'];
const teams = [
  ['研发团队', ['Milo','Nova','Echo','Kai'], [0,1,2,3]],
  ['创意工作室', ['Luna','Finn','Ray'], [3,4,0]],
  ['生活助理', ['Sunny','Joy'], [1,2]],
  ['研究小组', ['River','Eli','Tim'], [2,5,3]]
];
const samples = [
  // Project, title, preview, time, prompt
  [0,'本周提交统计','42 次提交，周四最活跃','09:41','帮我统计一下本周的代码提交，按天汇总。'],
  [0,'优化登录页加载速度','更新登录页依赖','09:26','检查登录页的加载性能，给出优化建议。'],
  [0,'排查 CI 构建失败','回归测试已完成 8 / 12 项','08:52','帮我检查最新的 CI 构建。'],
  [0,'补充 API 使用示例','已补充 3 个请求示例。','18:24','给新增的接口补几个例子。'],
  [0,'整理版本更新日志','更新日志已按功能分类。','15:30','整理一份简短的版本更新日志。'],
  [0,'重构消息列表组件','列表渲染已拆分成独立组件。','周一','把消息列表的渲染拆出去。'],
  [1,'首页配色方案','已整理三组配色方案。','昨天','帮我整理首页配色方案。'],
  [1,'移动端导航','建议保留两个常用入口。','周二','移动端导航怎么设计？'],
  [2,'季度规划','季度目标已更新。','周一','整理下季度的工作重点。'],
  [-1,'京都三日旅行计划','第二天去岚山逛小店','09:32','帮我安排京都三日游，不要太赶。'],
  [-1,'整理会议纪要','3 项决策，5 个待办','08:50','整理一下昨天的会议纪要。'],
  [-1,'如何理解向量数据库？','可以把它想象成一张语义地图。','昨天','如何理解向量数据库？'],
  [-1,'英文邮件润色','我保留了原意，语气更自然了。','昨天','帮我把这封英文邮件改得自然一点。'],
  [-1,'周末阅读清单','选了 5 本适合周末读的短篇集。','周一','推荐几本短篇集。']
];
function initialData(host) {
  const projects = (host ? ['Studio','Notes'] : ['Talos','Design','Notes']).map(name=>({
    name, path:'~/Projects/'+name.toLowerCase()
  }));
  const chats = samples.map(([project,title,preview,time,prompt],id)=>({
    project,title,preview,time,prompt,id,messages:[],state:id===1?'waiting':id===2?'running':''
  })).filter(c=>!host || [4,6,10,12].includes(c.id));
  const bots = teams.map(([name,names,colors],team)=>names.map((title,i)=>({
    title,color:colors[i],team,role:['Leader','开发','设计','测试'][i],
    preview:['本周的工作计划已经整理好了。','已修复移动端的布局问题。','新图标已经导出，请查收。','回归测试全部通过。'][i],
    time:['09:38','09:12','昨天','周一'][i],messages:[],id:'b'+team+i
  })));
  if(host) {
    bots[0][0].title='Athena';
    bots[0][1].title='Leo';
    bots[0][2].title='Iris';
    bots[0][3].title='Ren';
    chats.forEach((c,i)=>{
      c.id+=20;
      c.title=['导出图标资源','核对笔记格式','整理录音','编辑邀请函'][i];
      c.preview=['已导出 12 个图标。','格式检查完成。','已区分两位发言人。','已生成简短版本。'][i];
      c.prompt=c.title;
      c.time=['09:36','09:15','昨天','周一'][i];
    });
  }
  if(!host) {
    chats[10].state='question';
    chats[10].preview='有一项待办需要确认。';
  }
  return {projects,chats,bots,exchanges:[],...collectionData(host)};
}
function esc(value) {
  return String(value).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
}
const icon=(name,size=20)=>`<svg class="icon" style="width:${size}px;height:${size}px" aria-hidden="true"><use href="#${name}"/></svg>`;
const btn=(action,symbol,label,cls='round',size=21)=>`<button class="${cls}" data-do="${action}" aria-label="${esc(label)}">${icon(symbol,size)}</button>`;
const mark=(size=30)=>`<img src="${logo}" alt="" width="${size}" height="${size}">`;
const dot='<i class="dot"></i>';
const status=`<div class="status" aria-hidden="true">9:41<i></i><svg viewBox="0 0 78 16" width="78" height="16" fill="currentColor">
  <rect x="1" y="10" width="3.5" height="5" rx="1"/><rect x="6" y="7" width="3.5" height="8" rx="1"/><rect x="11" y="4" width="3.5" height="11" rx="1"/><rect x="16" y="1" width="3.5" height="14" rx="1"/>
  <path d="M25 5Q34-3 43 5L41 7Q34 1 27 7ZM28.3 8.5Q34 3.5 39.7 8.5L37.6 10.6Q34 7.5 30.4 10.6ZM31.5 12Q34 9.8 36.5 12L34 15Z"/>
  <rect x="49" y="2" width="25" height="12" rx="3.4" fill="none" stroke="currentColor" opacity=".45"/><rect x="50.8" y="3.8" width="21.4" height="8.4" rx="1.7"/><path d="M76 6q3 2 0 4Z"/>
</svg></div>`;

function phone(start,replace) {
  const shell = document.createElement('section');
  shell.className='phone';
  shell.innerHTML=`<div class="screen">${status}<div class="app"></div><div class="overlay"></div><div class="toast" role="status"></div></div>`;
  if(replace)replace.replaceWith(shell);
  else document.querySelector('main').append(shell);
  const $=s=>shell.querySelector(s);
  const app=$('.app'), overlay=$('.overlay');
  const computers=[initialData(0),initialData(1)];
  setupTeam(computers[0]);
  const prefs={nodes:computers.map((_,i)=>personalData(i)),computer:0,alerts:[true,true],point:null,weekly:false};
  const drafts={}, positions={}, configs={}, taskModes={}, recipients=new Set();
  let botDraft,citation,settingsFromGrid=false;
  let host=0, data=computers[0], history=['sessions'], current, chat, timer, online=true;
  // The local preview advances only after an explicit simulated Cloud response.
  let bootTimer,stage='',registered=3,ready=2;
  const readyComputers=()=>computers.slice(0,ready);
  function restoreDesktop(){
    if(computers.length<3){
      const pc=initialData(2);
      pc.projects=[{name:'Workspace',path:'D:/Workspace'}];
      pc.chats=[];
      pc.tasks=pc.tasks.filter(t=>t.kind==='内置');
      pc.files=[];pc.memories=[];
      pc.bots[0].forEach((b,i)=>{
        b.title=['Orion','Ivy','Lou','Pip'][i];b.preview='开始对话';b.previewOriginal='';b.time='';
      });
      computers.push(pc);
      prefs.nodes.push(personalData(2));
    }
    ready=registered=3;
  }
  function discoverComputer(){
    if(registered<2)ready=++registered;
    else if(registered===2)registered=3;
    else toast('没有新电脑，请检查登录账号');
  }
  function startup(next){
    clearTimeout(bootTimer);
    if(next==='help'){
      return sheet('登录帮助','<p>浏览器没有打开时，可重新发起授权。请在同一台手机上完成登录。</p>'+
        option('boot:pending','RefreshCw','重新打开登录页')+
        option('boot:expired','Clock3','模拟授权过期')+option('boot:denied','CircleX','模拟拒绝授权')+
        option('boot:network','CloudOff','模拟连接失败'));
    }
    if(next==='empty'||next==='signup'){registered=0;ready=0;}
    if(next==='pending'&&stage==='welcome'&&!registered){registered=3;ready=2;}
    if(next==='recover'){
      restoreDesktop();
      next='picker';
    }
    if(next==='refresh'){
      discoverComputer();
      next='picker';
    }
    stage=next;
    chat=null;
    app.innerHTML=startupView(stage,registered,ready);
    if(stage==='connecting'){
      bootTimer=setTimeout(()=>{
        if(!shell.isConnected)return;
        $('.boot h1').textContent='正在获取电脑列表';
        bootTimer=setTimeout(()=>{
          if(shell.isConnected)startup(registered?'picker':'empty');
        },530);
      },620);
    }
  }
  function enterComputer(i){
    if(!stage||i>=ready||!computers[i])return;
    clearTimeout(bootTimer);
    stage='';online=true;all=false;filter=0;
    history=['sessions'];
    host=prefs.computer=i;data=computers[i];
    draw();
  }

  const runs=executionPanel(shell,()=>({chat,data,computer:hosts[host]}));
  const list=p=>data.chats.filter(c=>c.project===p);
  const title=p=>p<0?'普通会话':data.projects[p].name;
  const context=c=>c.team!=null?teams[c.team][0]:title(c.project);
  const label=c=>c.team!=null?c.title:'Talos';
  const key=()=>(combined()?'all':host)+'/'+history.at(-1);
  function toast(text) {
    $('.toast').textContent=text;
    clearTimeout(timer);
    timer=setTimeout(()=>$('.toast').textContent='',2000);
  }
  let all=false;
  const combined=()=>all&&history.length===1;
  const scopeName=()=>combined()?'全部设备':hosts[host];
  const sources=()=>combined()?readyComputers().map((_,i)=>i):[host];
  const route=(device,action)=>combined()?'on:'+device+':'+action:action;
  const threads=()=>sources().flatMap(h=>computers[h].chats.map(c=>({...c,device:h})));
  const avatar='<span class="userAvatar">XJ</span>';
  function topbar(bots=false) {
    return `<div class="top"><button class="account" aria-label="个人账号" data-do="profile">${avatar}</button>
      <button class="device" data-do="devices">
        <span>${icon(!online?'TriangleAlert':combined()?'Monitor':host?'Monitor':'Laptop',18)}${online&&!combined()?dot:''}</span>
        ${online?scopeName():'连接中断'}${icon('ChevronDown',14)}</button>
      <div class="tools">${bots?'':btn('views','ListFilter','筛选会话','plain',21)}
      ${btn(bots?'searchBots':'search','Search','搜索','plain',21)}</div></div>`;
  }
  function nav(tab) {
    const tabs=[['sessions','House','Home'],['agents','UsersRound','Agents'],['more','LayoutGrid','更多功能']];
    const compose=tab==='sessions'?btn(combined()?'pickNew':'new:-1','SquarePen','新建会话','compose',23):'';
    return `<div class="dock"><nav aria-label="主导航">${tabs.map(([id,s,t])=>
      `<button data-do="${id}" aria-label="${t}" aria-current="${tab===id?'page':'false'}">${icon(s,23)}</button>`).join('')}</nav>${compose}</div>`;
  }
  function header(center,action='connection',symbol='Ellipsis') {
    return `<div class="bar">${btn('back','ChevronLeft','返回','round',24)}<div class="center">${center}</div>
      ${btn(action,symbol,symbol==='Search'?'搜索':symbol==='Plus'?'新建助手':'更多')}</div>`;
  }
  function row(c,withProject=false) {
    const waiting=c.state==='waiting', running=c.state==='running';
    const project=c.project<0?'普通会话':computers[c.device??host].projects[c.project].name;
    const source=combined()?hosts[c.device]+' · '+project:withProject?project:c.preview;
    const badge=c.state==='question'?'待回复':waiting?'待确认':running?'运行中':'';
    return `<button class="row ${waiting||c.state==='question'?'wait':running?'run':''}" data-do="${route(c.device,'chat:'+c.id)}">
      <span class="text"><b>${esc(c.title)}</b><small>
        ${badge?`<em>${badge}</em>`:''}${withProject&&!badge?icon(combined()?'Laptop':c.project<0?'MessageCircle':'Folder',14):''}
        <span>${esc(source)}</span></small></span>
      <span class="side">${withProject&&[3,4].includes(c.id)&&!c.rank?'昨天':c.time}</span></button>`;
  }
  function rank(c) {
    if (c.rank) return -c.rank;
    return [0,24,9,1,26,2,10,3,4,6,11,12,30,5,7,8,13,32].indexOf(c.id);
  }
  let filter=0;
  const views=['最近会话','普通会话','项目会话','待确认','运行中'];
  function sessions() {
    const visible=threads().filter(c=>[true,c.project===-1,c.project>=0,c.state==='waiting'||c.state==='question',c.state==='running'][filter]);
    return `${topbar()}<div class="scroll home">
      ${combined()||filter?'':`<div class="section"><h2>常用项目</h2><button data-do="projects">全部 ${icon('ChevronRight',14)}</button></div>
      <div class="projects">${data.projects.slice(0,3).map((p,i)=>`<button data-do="project:${i}">
        ${icon('Folder',20)}<b>${esc(p.name)}</b><small>${list(i).length}</small>${icon('ChevronRight',15)}</button>`).join('')}</div>`}
      <div class="section"><h2>${views[filter]}</h2>${filter?'<button data-do="view:0">清除筛选</button>':''}</div>
      ${visible.sort((a,b)=>rank(a)-rank(b)).map(c=>row(c,filter!==1)).join('')||'<p class="empty">暂无'+views[filter]+'</p>'}</div>${nav('sessions')}`;
  }
  function projectPage(p) {
    const project=data.projects[p], items=list(p);
    return `<div class="projectHead">
      ${header(`<small>${dot}${hosts[host]}</small>`,'projectMenu')}
      <div class="projectTitle"><div class="text"><h1>${esc(project.name)}</h1>
      <small>${esc(project.path)}</small></div></div></div>
      <div class="scroll projectRows">${items.length?['今天','昨天','更早'].map((day,i)=>{
        const matches=items.filter(c=>(c.time==='刚刚'||(c.time.includes(':')&&[0,1,2,24,26].includes(c.id))?0:c.id===3||c.id===4||c.time==='昨天'?1:2)===i);
        return matches.length?`<h3>${day}</h3>${matches.map(c=>row(c)).join('')}`:'';
      }).join(''):'<p class="empty">这个项目还没有会话。</p>'}</div>
      <div class="foot"><button class="projectCompose" data-do="new:${p}">${icon('Plus',20)}<span>在 ${esc(project.name)} 中新建会话</span></button></div>`;
  }
  function agents() {
    return `${topbar(true)}<div class="scroll home">
      <div class="section"><h2>我的团队</h2><small>${combined()?'按设备分组':(host?1:teams.length)+' 个团队'}</small></div>
      ${sources().map(h=>(combined()?`<h3>${hosts[h]}</h3>`:'')+teams.slice(0,h?1:teams.length).map(([name],i)=>{
        const members=computers[h].bots[i];
        return `<button class="team" data-do="${route(h,'team:'+i)}">
          <span class="text"><b>${name}</b><small>${members[0].title} 领队 · ${members.length} 位成员${i===0&&computers[h].work?.state==='pending'?'<span class="amber">· 待确认</span>':''}</small></span>
          <span class="stack">${members.slice(0,4).map(b=>face(b.color,38)).join('')}</span>${icon('ChevronRight',16)}</button>`;
      }).join('')).join('')}</div>${nav('agents')}`;
  }
  function member(c) {
    return `<button class="row member" data-do="${route(c.device,'chat:'+c.id)}">${face(c.color,50)}
      <span class="text"><b>${esc(c.title)} <span class="role">${esc(combined()?hosts[c.device]:c.role==='Leader'?'':c.role)}</span></b><small>${esc(c.preview)}</small></span>
      <span class="side">${c.time}</span></button>`;
  }
  function teamPage(t) {
    const [leader,...members]=data.bots[t];
    return `${header(teams[t][0]+'<small>'+hosts[host]+'</small>','addBot','Plus')}<div class="scroll home">
      <h3>Leader</h3>${member(leader)}
      <h3>团队成员</h3>${members.map(member).join('')}</div>${nav('agents')}`;
  }

  function report() {
    const bars=[4,8,5,12,7,4,2];
    return `<p>本周共提交了 <b>42 次</b>，比上周多 7 次。周四最活跃，有 12 次提交。</p>
      <div class="chart"><div><strong>每日提交</strong><small>12 月 21 日 – 27 日</small></div>
      <div class="bars">${bars.map((n,i)=>`<span>${n}<i style="height:${n*6}px"></i>周${'一二三四五六日'[i]}</span>`).join('')}</div></div>
      <p>改动集中在登录和消息同步模块。周四合入了新的登录流程。</p>
      <button class="file" data-do="report">${icon('FileText',22)}提交明细.csv ${icon('ChevronRight',16)}</button>`;
  }
  function reply(c) {
    if(c.id===0) return report();
    if(c.id===9)return '<p>建议每天只逛一个片区，减少来回坐车的时间。</p><div class="itinerary"><b>第一天 · 东山</b><p>上午去清水寺，从二年坂慢慢走到祇园。</p><b>第二天 · 岚山</b><p>早上去竹林和渡月桥，下午留给小店。</p><b>第三天 · 宇治</b><p>参观平等院，沿宇治川散步，再坐车回京都站。</p></div>';
    return c.team!=null?agentReply(c,data):sessionReply(c,hosts[host]);
  }
  const config=()=>configs[key()]??=composeOptions();
  function updateComposer(){
    const el=$('.composer');
    el.querySelector('.staged').remove();
    el.querySelector('.composeTools').remove();
    el.insertAdjacentHTML('beforeend',composerBar(chat,config()));
    resizeInput();
  }
  function conversation(c) {
    const who=label(c), mode=taskModes[key()];
    const answer=body=>`<div class="answer"><div>${c.team!=null?face(c.color,32):mark(32)}${esc(who)}</div>${body}</div>`;
    const prompt=msg=>msg?`<p class="bubble">${esc(msg)}</p>`:'';
    return `${header(`<b>${esc(c.title)}</b><small>${online?dot:''}${esc(context(c))} · ${hosts[host]}</small>`,'chatMenu')}
      <div class="scroll transcript">
      ${c.fresh?`<div class="welcome">${mark(67)}<h2>${c.project<0?'有什么可以帮你？':'在 '+esc(title(c.project))+' 中开始'}</h2>
        <button class="host" data-do="scope">${icon('Folder',16)}${esc(title(c.project))} ${icon('ChevronDown',15)}</button></div>`:
        `<div class="time">${c.time.includes(':')&&[0,1,2,9,10,24,26].includes(c.id)?'今天 ':''}${c.started??c.time}</div>
        ${c.prompt?prompt(c.prompt):''}${c.previewOriginal!==''?answer((c.team==null?sessionTrace(c):'')+reply(c)):''}
        ${sentTo(data,c.delivery)}
        ${c.messages.map(m=>prompt(m.user)+(m.files?.length?`<div class="sentFiles">${m.files.map(f=>esc(f.name)).join(" · ")}</div>`:"")+answer(`<p>${esc(m.bot)}</p>`)+sentTo(data,m.delivery)).join('')}`}
      </div>
      ${mode?`<button class="taskLink" data-do="clearMode">${mode==='Goal'?'Goal · 持续推进目标':'Loop · 每 30 分钟'} ${icon('X',15)}</button>`:taskLink(data,c)}
      <div class="composer"><textarea rows="1" aria-label="消息" placeholder="${mode?'描述要执行的任务…':'发送给 '+esc(who)+'…'}">${esc(drafts[key()]??'')}</textarea>
      ${composerBar(c,config())}</div>`;
  }
  function draw() {
    runs.dismiss(false);
    const [page,id]=history.at(-1).split(':');
    current=Number(id);
    chat=null;
    if(page==='chat') chat=[...data.chats,...data.bots.flat()].find(c=>String(c.id)===id);
    if(page==='new') chat={fresh:true,project:current,title:'新会话',messages:[],previewOriginal:''};
    const source=history.at(-2)?.split(':')[1];
    app.innerHTML=chat?conversation(chat):
      page==='profile'?profileView(prefs,avatar,online,ready):
      page==='settings'?settingsView(prefs,online):
      page==='usage'?usageView(prefs):
      page==='browse'?collectionsPage(current,data,hosts[host]):
      page==='exchange'?exchangePage(data,current,data.bots.flat().find(p=>p.id===source),hosts[host]):
      page==='work'?workPage(data.work,hosts[host],header):page==='team'?teamPage(current):page==='agents'?agents():page==='project'?projectPage(current):sessions();
    const scroll=$('.scroll');
    scroll.scrollTop=positions[key()]??(chat?.messages.length?scroll.scrollHeight:0);
    if(page==='exchange'){
      const target=$('[data-anchor]');
      const factor=scroll.getBoundingClientRect().height/scroll.offsetHeight;
      scroll.scrollTop+=(target.getBoundingClientRect().top-scroll.getBoundingClientRect().top)/factor-55;
      target.focus({preventScroll:true});
    }
    if(chat) resizeInput();
    if(!online&&!$('.top'))app.insertAdjacentHTML('afterbegin','<button data-do="connection" class="offline">连接中断，点击重试</button>');
  }
  function go(target) {
    if($('.scroll'))positions[key()]=$('.scroll').scrollTop;
    if(target==='back')history.pop();
    else if(['sessions','agents'].includes(target))history=[target];
    else history.push(target);
    draw();
  }
  function resizeInput() {
    const input=$('textarea');
    input.style.height='auto';
    input.style.height=Math.min(104,input.scrollHeight)+'px';
    $('.send').disabled=!input.value.trim()&&(!config().files.length||!!taskModes[key()]);
    $('.send').setAttribute('aria-label',chat.state&&!(chat.state==='running'&&prefs.nodes[host].policy==='steer')?'排队发送':'发送');
  }
  function send() {
    const text=$('textarea').value.trim();
    if($('.send').disabled) return;
    if(!online)return connection();
    const mode=taskModes[key()];
    delete taskModes[key()];
    delete drafts[key()];
    const submitted=config(), files=submitted.files;
    submitted.files=[];
    if(chat.fresh){
      delete configs[key()];
      positions[(all?'all':host)+'/sessions']=0;
      positions[host+'/project:'+chat.project]=0;
      filter=0;
      chat.id=data.chats.length+100;
      chat.title=Array.from(text||files[0].name).slice(0,26).join('');
      chat.fresh=false;
      data.chats.unshift(chat);
      history[history.length-1]='chat:'+chat.id;
      configs[key()]=submitted;
    }
    if(mode)data.tasks.unshift({kind:mode,name:chat.title,chat:chat.id,info:text,state:mode==='Loop'?'已安排':'进行中',detail:mode==='Loop'?'每 30 分钟':'刚刚开始'});
    chat.started??=chat.time??'刚刚';
    chat.previewOriginal??=chat.preview;
    const runningReply=chat.state?
      (chat.state!=='running'||prefs.nodes[host].policy==='queue'?'消息已排队，当前任务结束后发送。':'已将这条补充发给正在运行的任务。'):null;
    chat.messages.push({user:text,files,bot:runningReply??(mode?'已创建 '+mode+'，可在自动化中管理。':'已收到。这是原型演示，消息只保留在当前预览中。')});
    chat.time='刚刚';
    chat.rank=Date.now();
    if(chat.team==null) data.chats.sort((a,b)=>rank(a)-rank(b));
    if(!chat.state)chat.preview=text||files[0].name;
    delete positions[key()];
    draw();
  }
  let opener;
  function closeSheet() {
    if(!overlay.firstChild)return;
    overlay.innerHTML='';
    overlay.dataset.previous='';
    app.inert=false;
    if(opener?.isConnected)opener.focus({preventScroll:true});
    opener=null;
  }
  function sheet(name,body,previous='') {
    overlay.dataset.previous=previous;
    if(app.contains(document.activeElement))opener=document.activeElement;
    app.inert=true;
    overlay.innerHTML=`<div class="shade"><section role="dialog" aria-modal="true" aria-label="${esc(name)}">
      <div class="sheetHead"><h2>${esc(name)}</h2>${btn('close','X','关闭','round subtle',18)}</div>${body}</section></div>`;
    (overlay.querySelector('input:not([aria-label="搜索设备"])')??overlay.querySelector('button')).focus({preventScroll:true});
  }
  function option(action,symbol,name,subtitle='',checked=false) {
    return `<button data-do="${action}" class="opt">${icon(symbol,21)}<span class="text"><b>${esc(name)}</b>${subtitle?`<small>${esc(subtitle)}</small>`:''}</span>
      ${icon(checked?'Check':'ChevronRight',17)}</button>`;
  }
  function more() {
    const tools=[...catalogs.map(([symbol,name],i)=>['browse:'+i,symbol,name]),['devices','Monitor','设备']];
    sheet('更多功能',`<div class="launcher">${tools.map(([action,symbol,name])=>
      `<button data-do="${action}">${icon(symbol,24)}${name}</button>`).join('')}</div>`+option('settings','Settings','设置'));
  }
  function devices() {
    if(!online)return connection();
    sheet('选择设备',`<label class="deviceSearch">${icon('Search',18)}<input type="search" aria-label="搜索设备" placeholder="搜索设备"></label>
      <div class="deviceList"></div>
      <button class="endpoint" data-do="connection">${dot}${endpoint}${icon('ChevronRight',15)}</button>`);
    const input=$('input');
    function update(){
      const q=input.value.trim().toLowerCase();
      const device=(i,symbol,state)=>hosts[i].toLowerCase().includes(q)?
        option('host:'+i,symbol,hosts[i],state,!combined()&&host===i):'';
      const active=readyComputers().map((_,i)=>device(i,i?'Monitor':'Laptop','在线')).join('');
      const offline=registered>ready?device(2,'Server','离线'):'';
      $('.deviceList').innerHTML=(!q?option('host:all','Monitor','全部设备','',combined()):'')+
        (active?'<h3>在线设备</h3>'+active:'')+(offline?'<h3>离线设备</h3>'+offline:'')+
        (!active&&!offline?'<p>没有匹配的设备</p>':'');
    }
    input.oninput=update;
    update();
  }
  function pickDevice(action) {
    sheet('选择执行设备',readyComputers().map((_,i)=>option('on:'+i+':'+action,i?'Monitor':'Laptop',hosts[i],'在线')).join(''));
  }
  function connection() {
    sheet('连接服务',`<div class="service">${mark(42)}<div><b>Talos Connections</b><small>${endpoint}</small></div></div>
      <p>${online?'已连接 · 使用 Talos Cloud 登录':'连接服务暂时不可用，请检查手机网络。'}</p>
      ${online?option('devices','Monitor','选择设备',scopeName())+option('enroll','Plus','添加电脑'):''}
      <button class="secondary" data-do="network">${online?'模拟连接中断':'重新连接'}</button>`);
  }
  function projects(select=false) {
    sheet(select?'选择会话范围':'项目',(select?option('scopeTo:-1','MessageCircle','普通会话','不绑定项目',chat.project===-1):'')+
      sources().map(h=>computers[h].projects.map((p,i)=>option(route(h,(select?'scopeTo:':'project:')+i),'Folder',p.name,combined()?hosts[h]+' · '+p.path:p.path,select&&i===chat.project)).join('')).join('')+
      (select?'':option('addProject','FolderPlus','添加项目')));
  }
  function search(bots) {
    sheet(bots?'搜索团队成员':'搜索会话',`<input type="search" placeholder="${bots?'成员名称':'标题、项目或消息'}" aria-label="搜索"><div class="results"></div>`);
    function filter() {
      const term=$('input').value.trim().toLowerCase();
      const items=bots?sources().flatMap(h=>computers[h].bots.slice(0,h?1:teams.length).flat().map(c=>({...c,device:h}))):threads();
      $('.results').innerHTML=items.filter(c=>[c.title,hosts[c.device],c.team!=null?teams[c.team][0]:c.project<0?'普通会话':computers[c.device].projects[c.project].name,c.preview,c.prompt,...c.messages.map(m=>m.user)].join(' ').toLowerCase().includes(term))
        .map(c=>bots?member(c):row(c,true)).join('')||'<p>没有找到相关内容</p>';
    }
    $('input').oninput=filter;
    filter();
  }
  const projectFolders=['~/Projects/api','~/Projects/mobile','~/Projects/website'];
  function newItem(bot) {
    const t=history.at(-1).startsWith('team:')?current:0;
    if(bot){
      botDraft={name:'',team:t,defaults:composeOptions()};
      return sheet('新建助手',agentForm(botDraft,host));
    }
    sheet('添加项目',`<p>${hosts[host]}</p><label>电脑上的项目目录<input maxlength="64" placeholder="~/Projects/example"></label>
      <button class="primary" data-do="saveProject">添加项目</button>
      ${projectFolders.map((path,i)=>data.projects.some(p=>p.path===path)?'':option('path:'+i,'FolderOpen',path)).join('')}`);
  }

  // A collection stays bound to the computer selected on entry.
  function collectionAction(type,n,input) {
    const computer=hosts[host], catalog=history.at(-1).split(':');
    const state=data.filters[catalog[1]];
    const t=data.tasks[n];
    switch(type) {
      case 'browse':
        data.filters[n]={group:0,query:''};
        return go('browse:'+n);
      case 'segment':
        state.group=n;
        positions[key()]=0;
        return draw();
      case 'filterMemory':
        return sheet('记忆类型',memoryKinds.map((name,i)=>option('segment:'+i,memorySymbols[name]??'Brain',name,'',state.group===i)).join(''));
      case 'path':
        newItem(false);
        overlay.querySelector('input').value=projectFolders[n];
        return;
      case 'renameProject':
        return sheet('重命名项目',`<p>${esc(data.projects[current].path)}</p>
          <input aria-label="项目名称" value="${esc(title(current))}" maxlength="64">
          <button class="primary" data-do="saveName">保存名称</button>`);
      case 'saveName':
        data.projects[current].name=input;
        return draw();
      case 'fileInfo':{
        const f=data.files[n];
        return sheet(f.name,`<p>${f.size} · ${computer}</p><pre class="preview">${esc(f.body)}</pre>`+
          option('cite:'+n,'AtSign','在对话中引用'));
      }
      case 'cite':
        return sheet('引用到会话',option('newCitation:'+n,'SquarePen','新建普通会话')+
          data.chats.map(c=>option('citeTo:'+c.id,'MessageCircle',c.title,title(c.project))).join(''));
      case 'pluginInfo':{
        const plugin=data.plugins[n], local=plugin.kind!=='插件';
        return sheet(plugin.name,`<div class="actor">${glyph(plugin.glyph)}<div><b>${plugin.kind}</b><small>${computer} · ${plugin.kind==='Skill'?'本地只读':plugin.enabled?'已启用':'已停用'}</small></div></div>
          <p class="description">${plugin.body}</p>${local?'':`<button class="secondary" data-do="togglePlugin:${n}">${plugin.enabled?'停用':'启用'}插件</button>`}`);
      }
      case 'togglePlugin':{
        const plugin=data.plugins[n];
        if(plugin.kind!=='插件')return;
        plugin.enabled=!plugin.enabled;
        draw();
        return toast(plugin.name+(plugin.enabled?'已启用':'已停用'));
      }
      case 'memoryInfo':{
        const m=data.memories[n];
        return sheet(m.name,`<p>${m.kind} · 重要性${m.priority} · ${m.date}</p><p class="description">${m.body}</p>`+
          option('daily:'+n,'CalendarDays','查看当日记忆',computer));
      }
      case 'daily':{
        const date=data.memories[n].date;
        return sheet(date+'的记忆',data.memories.filter(m=>m.date===date).map(m=>`<div class="daily"><b>${m.name}</b><p>${m.body}</p></div>`).join(''));
      }
      case 'newTask':return sheet('新建自动化',`<p>在 ${computer} 上开启新会话，发送后启动任务。</p>`+
        option('composeTask:0','Target','Goal','持续推进一个目标')+option('composeTask:1','Repeat2','Loop','每 30 分钟重复一次'));
      case 'composeTask':
        go('new:-1:automation');
        taskModes[key()]=n?'Loop':'Goal';
        draw();
        return $('textarea').focus();
      case 'clearMode':
        positions[key()]=$('.scroll').scrollTop;
        delete taskModes[key()];
        return draw();
      case 'taskInfo':return sheet(t.name,taskActions(t,n,computer,!!chat));
      case 'returnChat':
        if(chat?.id!==t.chat)go('chat:'+t.chat);
        return;
      case 'toggleTask':
        if(t.ended||t.kind==='Loop')return;
        if(t.state==='已暂停'){
          t.state=t.resume??'进行中';
          t.detail=t.beforePause??t.detail;
        }else{
          t.resume=t.state;
          t.beforePause=t.detail;
          t.state='已暂停';
          if(t.kind==='内置')t.detail='日程已暂停';
        }
        if(chat)runs.refresh();else draw();
        return toast(t.state);
      case 'stopLoop':return sheet('停止循环？',`<p>“${esc(t.name)}”将不再自动执行，已有对话会保留。</p>
        <button class="primary" data-do="confirmStop:${n}">确认停止</button><button class="secondary" data-do="taskInfo:${n}">取消</button>`);
      case 'confirmStop':
        t.ended=true;t.state='已停止';t.detail='刚刚';
        if(catalog[0]==='browse')state.group=1;
        if(chat)runs.refresh();else draw();return toast('循环已停止');
      case 'runTask':
        t.last='刚刚 · 成功';
        return sheet(t.name,taskActions(t,n,computer));
    }
  }
  function insertCitation(file) {
    const field=$('textarea');
    field.value+=(field.value&&!field.value.endsWith(' ')?' ':'')+'@'+file.name+' ';
    field.dispatchEvent(new Event('input',{bubbles:true}));
    field.focus();
  }
  function peersSheet() {
    const members=data.bots[chat.team].filter(p=>p!==chat);
    sheet('联系团队成员',`<p>${teams[chat.team][0]} · ${hosts[host]} · 可多选</p>`+
      members.map(p=>`<button class="opt" data-do="peer:${p.id}" aria-pressed="${recipients.has(p)}">
      ${face(p.color,36)}<span class="text"><b>${esc(p.title)}</b><small>${p.role}</small></span>
      <span class="pick">${recipients.has(p)?icon('Check',15):''}</span></button>`).join('')+
      `<button class="primary advance" data-do="forward" ${recipients.size?'':'disabled'}>下一步${recipients.size?' · '+recipients.size:''}</button>`);
  }
  function forwardSheet(){
    const people=[...recipients], names=people.map(p=>p.title).join('、');
    if(!people.length)return;
    sheet('联系 '+names,(people.length===1?option('chat:'+people[0].id,'MessageCircle','直接和 '+names+' 对话'):'')+
      `<label class="request">请 ${esc(chat.title)} 转交给 ${esc(names)}
        <input maxlength="240" placeholder="写下要转交的内容"></label>
        <button class="primary" data-do="delegate">${icon('ArrowRight',18)}确认转交</button>
        <button class="changePeers" data-do="pickAgain">重新选择成员</button>`);
  }
  function forwardMessage(input){
    const people=[...recipients].filter(p=>p!==chat&&data.bots[chat.team].includes(p));
    if(!people.length)return;
    const ids=people.map(peer=>{
      const index=data.exchanges.length;
      data.exchanges.push({from:chat,to:peer,note:input,time:'刚刚'},
        {from:peer,to:chat,note:'收到，我会核对后把结果发给你。',time:'刚刚'});
      return index;
    });
    const names=people.map(p=>p.title).join('、');
    chat.previewOriginal??=chat.preview;
    chat.messages.push({user:`请转交给 ${names}：${input}`,bot:'已经转交，收到结果后我会告诉你。',delivery:ids});
    chat.preview='已转交给 '+names;
    chat.time='刚刚';
    recipients.clear();
    delete positions[key()];
    draw();
  }

  function handle(action,targeted=false) {
    if(action==='close'&&overlay.dataset.previous)action=overlay.dataset.previous;
    const [type,id]=action.split(':'), n=Number(id);
    const input=overlay.querySelector('input')?.value.trim(), team=Number(overlay.querySelector('select')?.value);
    if((type==='botProviders'||type==='botModels')&&input!==undefined){
      botDraft.name=input;
      botDraft.team=team;
    }
    if(type==='saveName'&&!input)return toast('请输入项目名称');
    if(type==='cite')citation=data.files[n];
    if(type==='delegate'&&!input)return toast('请填写要转交的内容');
    if(type==='saveBot'||type==='saveProject') {
      if(!input||!input.split('/').at(-1))return toast('请填写完整信息');
      if(type==='saveBot'&&data.bots.flat().some(b=>b.title===input))return toast('这个名字已经使用过了');
      if(type==='saveProject'&&data.projects.some(p=>p.path===input))return toast('项目已经存在');
    }
    const fromGrid=!!$('.launcher');
    closeSheet();
    if(type==='boot')return startup(id);
    if(type==='enter')return enterComputer(n);
    if(!online&&!['network','appearance','connection','close','back','sessions','agents','more','settings','profile','theme','alerts','alert','askLogout','login'].includes(type))return connection();
    if(chat&&$('.runTray')&&['workers','worker','loops','taskInfo','stopLoop'].includes(type)){
      if(type!=='worker'||runs.open())return runs.show(action);
    }
    switch(type) {
      case 'dismissRun':return runs.dismiss();
      case 'returnRun':return runs.show(action.slice('returnRun:'.length),true);
      case 'pastWorkers':return sheet('子代理',workerList(chat));
      case 'worker':return sheet('执行详情',workerDetail(chat,n,hosts[host])+option('pastWorkers','ChevronLeft','返回子代理列表'));
      case 'close':return;
      case 'devices':return devices();
      case 'pickNew':return pickDevice('new:-1');
      case 'on':
        host=n;data=computers[n];
        return handle(action.split(':').slice(2).join(':'),true);
      case 'agents':case 'sessions':case 'back':case 'chat':case 'team':case 'project':case 'new':
        if(type==='back'&&history.at(-1)==='settings'&&settingsFromGrid){
          go('back');
          settingsFromGrid=false;
          return more();
        }
        if(type==='back'&&history.at(-1).startsWith('browse:')){
          go('back');
          return more();
        }
        if(type==='project'&&!['sessions','browse:0'].includes(history.at(-1)))go('sessions');
        if(type==='chat'&&!id.startsWith('b')&&history.at(-1).startsWith('project:')&&data.chats.find(c=>c.id===n).project!==current)go('sessions');
        if(type==='chat'&&id.startsWith('b')&&history.at(-1)==='agents')go('team:'+id[1]);
        if(type==='new'&&chat)history=n<0?['sessions']:['sessions','project:'+n];
        go(action);
        if(type==='new')$('textarea').focus({preventScroll:true});
        return;
      case 'profile':case 'settings':{
        if(history.at(-2)===type)return handle('back');
        if(history.length===1)prefs.computer=host;
        if(type==='settings')settingsFromGrid=fromGrid;
        return go(type);
      }
      case 'usage':
        prefs.point=null;
        return go('usage');
      case 'period':
        prefs.weekly=!!n;prefs.point=null;
        return draw();
      case 'point':
        prefs.point=prefs.point===n?null:n;
        return draw();
      case 'prefHost':
        return sheet('选择电脑','<p>仅切换个人中心和设置中的电脑，不影响会话。</p>'+
          prefs.nodes.slice(0,ready).map((node,i)=>option('prefPick:'+i,i?'Monitor':'Laptop',hosts[i],'在线',prefs.computer===i)).join(''));
      case 'prefPick':
        prefs.computer=n;
        prefs.point=null;
        return draw();
      case 'appearance':return sheet('外观',appearanceChoices());
      case 'theme':return setTheme(id);
      case 'alerts':return sheet('通知',alertsBody(prefs));
      case 'alert':
        prefs.alerts[n]=!prefs.alerts[n];
        draw();
        sheet('通知',alertsBody(prefs));
        overlay.querySelectorAll('[role=switch]')[n].focus({preventScroll:true});
        return;
      case 'followUp':return sheet('运行时追加消息',followUpBody(prefs,option));
      case 'policy':
        prefs.nodes[prefs.computer].policy=id;
        return draw();
      case 'instructions':
        return sheet('工作区指令',`<p>${hosts[prefs.computer]} · IDENTITY.md</p><p class="description">${esc(prefs.nodes[prefs.computer].instructions)}</p><p>在电脑端编辑此工作区的指令。</p>`);
      case 'askLogout':
        return sheet('退出登录？','<p>这台手机将断开 Talos Cloud 连接。电脑上的任务会继续运行。</p><button class="primary" data-do="login">退出登录</button><button class="secondary" data-do="close">取消</button>');
      case 'connection':return connection();
      case 'network':positions[key()]=$('.scroll').scrollTop;online=!online;draw();return online?toast('已重新连接'):connection();
      case 'host':
        if(n===2&&ready<3)return sheet('Studio PC 已离线','<p>服务连接正常。电脑上线后才能查看会话。</p>'+guideSteps(offlineSteps)+
          '<button class="primary" data-do="retryDesktop">重新检查状态</button>'+option('devices','Monitor','选择其他电脑'));
        if(id==='all'||all||host!==n){
          filter=0;all=id==='all';
          if(!all){host=n;data=computers[n];}
          history=[history[0]];draw();
        }
        return;
      case 'retryDesktop':restoreDesktop();return devices();
      case 'enroll':return sheet('添加电脑',guideSteps(addSteps)+option('refreshDevices','RefreshCw','刷新电脑列表'));
      case 'refreshDevices':
        discoverComputer();
        return devices();
      case 'more':return more();
      case 'browse':
        if(combined()&&!targeted)return pickDevice(action);
        return collectionAction(type,n,input);
      case 'citeTo':case 'newCitation':
        go(type==='citeTo'?'chat:'+n:'new:-1');
        return insertCitation(citation);
      case 'login':
        clearTimeout(bootTimer);
        return phone(['boot:logout'],shell);
      case 'views':return sheet('显示会话',views.map((v,i)=>option('view:'+i,['Clock3','MessageCircle','Folder','CircleAlert','Activity'][i],v,'',i===filter)).join(''));
      case 'view':filter=n;positions[key()]=0;draw();return;
      case 'projects':return projects();
      case 'scope':return projects(true);
      case 'scopeTo':
        if(n!==chat.project){
          history=n<0?['sessions','new:-1']:['sessions','project:'+n,'new:'+n];
          draw();
          toast('已切换范围，原草稿保留在原处');
        }
        return;
      case 'search':case 'searchBots':return search(type==='searchBots');
      case 'addProject':case 'addBot':if(combined()&&!targeted)return pickDevice(type);return newItem(type==='addBot');
      case 'saveProject':
        data.projects.push({name:input.split('/').at(-1),path:input});
        if(history.at(-1)!=='browse:0')go('sessions');
        return go('project:'+(data.projects.length-1));
      case 'botForm':return sheet('新建助手',agentForm(botDraft,host));
      case 'botProviders':return sheet('Agent Provider',providerList(botDraft.defaults.provider,host,'botProvider'),'botForm');
      case 'botProvider':
        resetProvider(botDraft.defaults,id,host);
        return handle('botForm');
      case 'botModels':
        return sheet('默认模型',providerLine(botDraft.defaults.provider,availableProviders(host).length>1?'botProviders':null)+modelChoices(botDraft.defaults,false,true)+
          '<button class="secondary" data-do="botForm">完成</button>','botForm');
      case 'botModel':
        botDraft.defaults.model=n;
        return handle('botModels');
      case 'botEffort':
        botDraft.defaults.effort[botDraft.defaults.model]=n;
        return handle('botForm');
      case 'saveBot':{
        const agentId='b'+team+data.bots[team].length;
        configs[host+'/chat:'+agentId]=structuredClone(botDraft.defaults);
        data.bots[team].push({title:input,team,id:agentId,defaults:botDraft.defaults,role:'成员',color:3,preview:'开始对话',previewOriginal:'',time:'',messages:[]});
        botDraft=null;
        go('agents');return go('team:'+team);
      }
      case 'projectMenu':return sheet(title(current),option('renameProject','Pencil','重命名项目')+option('search','Search','搜索全部会话')+option('projects','Folder','切换项目')+option('connection','Laptop',hosts[host],data.projects[current].path));
      case 'chatMenu':if(chat.fresh)return sheet('新会话',option('connection','Laptop',hosts[host])+option('scope','Folder',context(chat))+option('model','SlidersHorizontal','模型',selectionLabel(config())));
        return sheet(chat.title,(workersFor(chat).length&&!$('.runPill[data-do="workers"]')?option('pastWorkers','Bot','子代理记录'):'')+option('connection','Laptop',hosts[host],context(chat))+
        (chat.team!=null?option('activity','Activity','协作动态')+option('peers','UsersRound','联系团队成员')+option('routines','Clock3','例行任务')+option('library','Library','资料库'):
        option('new:'+chat.project,'SquarePen',chat.project<0?'新建普通会话':'在此项目新建会话'))+option('model','SlidersHorizontal','模型',selectionLabel(config())));
      case 'activity':return sheet('协作动态',activityBody(chat,data));
      case 'peers':
        recipients.clear();
        return peersSheet();
      case 'pickAgain':return peersSheet();
      case 'peer':{
        const peer=data.bots[chat.team].find(p=>p.id===id&&p!==chat);
        if(!peer)return;
        if(recipients.has(peer))recipients.delete(peer);
        else recipients.add(peer);
        peersSheet();
        overlay.querySelector('[data-do="peer:'+id+'"]').focus();
        return;
      }
      case 'forward':return forwardSheet();
      case 'delegate':return forwardMessage(input);
      case 'exchange':{
        const e=data.exchanges[n];
        if(e&&(e.from===chat||e.to===chat)&&e.from.team===e.to.team)go(action);
        return;
      }
      case 'openPeer':
        go('back');
        return go('chat:'+id);
      case 'work':
        if(data.work&&[data.work.leader,data.work.owner].includes(chat))return go('work');
        return;
      case 'workInfo':return sheet('任务信息',option('owner','Bot','Nova · 负责人','研发团队 · '+hosts[host])+
        '<p>Milo 委派 · Kai 复核</p><p>授权仅适用于这项任务中的本次命令。</p>');
      case 'owner':
        go('back');
        if(chat!==data.work.owner)go('chat:'+data.work.owner.id);
        return;
      case 'work-allow':case 'work-deny':case 'work-stop':
        if(history.at(-1)!=='work'||data.work.state!=='pending')return;
        resolveWork(data,{'work-allow':'allowed','work-deny':'denied','work-stop':'stopped'}[type]);
        return draw();
      case 'routines':case 'library':
        return sheet({routines:'例行任务',library:'资料库'}[type],'<p>暂无内容</p>'+option('chatMenu','ChevronLeft','返回助手详情'));
      case 'model':{
        const canSelect=chat.fresh&&chat.team==null&&availableProviders(host).length>1;
        return sheet('模型',providerLine(config().provider,canSelect?'providers':null)+modelChoices(config(),!!chat.state));
      }
      case 'providers':
        if(!chat.fresh||chat.team!=null)return;
        return sheet('Agent Provider',providerList(config().provider,host,'provider'),'model');
      case 'provider':
        if(!chat.fresh||chat.team!=null)return;
        resetProvider(config(),id,host);
        updateComposer();
        return handle('model');
      case 'chooseModel':
        if(chat.state||!providerProfiles[config().provider].models.includes(n))return;
        if(composerModels[n].imagesOnly&&config().files.some(f=>!f.image))return toast('请先移除非图片附件');
        config().model=n;
        updateComposer();
        return handle('model');
      case 'effort':
        if(chat.state)return;
        config().effort[config().model]=n;
        return updateComposer();
      case 'permission':
        if(chat.state)return sheet('权限模式',`<p>${accessChoices[config().access][1]} · 任务结束后可更改。</p>`);
        return sheet('权限模式',providerProfiles[config().provider].access.map(i=>{
          const [symbol,name,info]=accessChoices[i];
          return option('access:'+i,symbol,name,info,i===config().access);
        }).join(''));
      case 'access':
        if(chat.state||chat.team!=null||n===config().access||!providerProfiles[config().provider].access.includes(n))return;
        if(n===3)return sheet('允许完全访问？',`<p>${esc(chat.title)} · ${hosts[host]}</p><p>此会话将解除沙箱限制。Talos 可在电脑策略允许的范围内读写文件和访问网络，部分操作无需再确认。</p>
          <button class="primary" data-do="grant">仅此会话允许</button><button class="secondary" data-do="permission">取消</button>`);
        config().access=n;
        return updateComposer();
      case 'grant':
        if(chat.state||chat.team!=null)return;
        config().access=3;
        return updateComposer();
      case 'attachment':return sheet('添加',addChoices(chat,data,config(),option));
      case 'mode':
        taskModes[key()]=id;
        positions[key()]=$('.scroll').scrollTop;
        draw();
        return $('textarea').focus();
      case 'existing':
        return sheet('已有文件',data.files.map((f,i)=>option('attach:'+i,f.glyph,f.name,f.size,config().files.includes(f))).join('')||'<p>暂无文件</p>');
      case 'attach':
        if(!config().files.includes(data.files[n]))config().files.push(data.files[n]);
        return updateComposer();
      case 'removeFile':
        config().files.splice(n,1);
        return updateComposer();
      case 'photo':case 'upload':{
        const picker=document.createElement('input'), owner=config();
        picker.type='file';
        picker.multiple=true;
        if(type==='photo')picker.accept='image/*';
        picker.onchange=()=>{
          if(!shell.isConnected||!chat||config()!==owner)return;
          for(const file of picker.files){
            const image=file.type.startsWith('image/');
            if(!image&&composerModels[owner.model].imagesOnly){toast('当前模型仅支持图片');continue;}
            const ref=[file.name,file.size,file.lastModified].join('/');
            if(!owner.files.some(f=>f.ref===ref))owner.files.push({ref,image,name:file.name,glyph:image?'Image':'FileText'});
          }
          updateComposer();
        };
        return picker.click();
      }
      case 'send':return send();
      case 'stop':case 'allow':case 'deny':
        if(type==='stop'?chat.state!=='running':chat.state!=='waiting')return;
        for(const t of data.tasks.filter(t=>t.kind==='Goal'&&t.chat===chat.id&&!t.ended)){
          t.state=type==='allow'?'进行中':'已暂停';
          t.resume='进行中';
          t.detail=type==='allow'?'正在验证登录页':'未授权更新依赖';
          t.beforePause=t.detail;
        }
        chat.decision=type;
        positions[key()]=$('.scroll').scrollTop;
        chat.state='';
        chat.previewOriginal=chat.preview={stop:'已停止回归测试。',allow:'已允许一次，依赖和锁文件已更新。',deny:'已拒绝更新，项目文件保持原样。'}[type];
        return draw();
      case 'answer':
        if(chat.state!=='question')return;
        chat.choice=id;
        positions[key()]=$('.scroll').scrollTop;
        chat.state='';
        chat.previewOriginal=chat.preview=id==='keep'?'已整理 5 项待办，其中 1 项待认领。':'已整理 4 项待办，未列入无负责人的事项。';
        return draw();
      case 'minutes':
        return sheet('周会待办.md','<p>本周待办</p><ol><li>跟进登录页性能 · 许宁</li><li>更新测试用例 · 陈辰</li><li>复核移动端布局 · 林嘉</li><li>整理发布说明 · 周杨</li>'+
          (chat.choice==='keep'?'<li>确认下周的发布时间 · 待认领</li>':'')+'</ol>');
      case 'report':
        return sheet('提交明细.csv','<p>Talos · 每日提交次数</p><pre>日期,提交次数\n12-21,4\n12-22,8\n12-23,5\n12-24,12\n12-25,7\n12-26,4\n12-27,2</pre>');
      default:return collectionAction(type,n,input);
    }
  }
  shell.addEventListener('click',event=>{
    const action=event.target.closest('[data-do]')?.dataset.do;
    if(action)handle(action);
    else if(event.target.classList.contains('shade'))handle('close');
  });
  shell.addEventListener('input',event=>{
    if(event.target.matches('.collectionHead input')){
      data.filters[current].query=event.target.value;
      $('.records').innerHTML=records(current,data);
      $('.records').scrollTop=0;
    }
    if(event.target.matches('textarea')){runs.dismiss(false);drafts[key()]=event.target.value;resizeInput();}
  });
  shell.addEventListener('keydown',event=>{
    if(event.key==='Escape'){if(runs.open())runs.dismiss();else handle('close');}
    if(event.target.matches('textarea')&&event.key==='Enter'&&!event.isComposing&&!event.shiftKey&&!matchMedia('(pointer:coarse)').matches){
      event.preventDefault();handle('send');
    }
  });
  if(start.includes('loops')){
    data.tasks.push({kind:'Loop',name:'跟进失败用例',chat:2,info:'复查之前失败的用例，确认是否已修复。',state:'已安排',detail:'每 60 分钟 · 下次 10:30'});
  }
  draw();
  start.forEach(action=>{
    if(action==='agentExample'){
      overlay.querySelector('input').value='Rowan';
      return;
    }
    if(action==='sessionExample'){
      drafts[key()]='检查本周的构建结果。';
      return draw();
    }
    if(action!=='example')return handle(action);
    drafts[key()]='结合提交明细，整理一份本周开发周报。';
    config().files.push(data.files[1]);
    config().model=1;
    config().effort[1]=2;
    draw();
  });
}
const boards={
  '首次登录':[['boot:welcome'],['boot:pending'],['boot:picker']],
  '连接帮助':[['boot:empty'],['boot:offline'],['boot:network']],
  '子代理':[['chat:2'],['chat:2','workers'],['chat:2','workers','worker:0']],
  '目标与循环':[['chat:1','taskInfo:0'],['chat:2','taskInfo:1'],['chat:2','loops']],
  '主导航':[[],['agents'],['more']],
  '个人中心':[['profile'],['profile','usage'],['profile','settings']],
  '偏好设置':[['settings','appearance'],['settings','alerts'],['settings','followUp']],
  '对话输入':[[],['attachment'],['model']].map(path=>['chat:0','example',...path]),
  '权限模式':[['permission'],['permission','access:3'],['permission','access:3','grant']].map(path=>['chat:4',...path]),
  '新建会话':[['new:0','model','providers'],['new:0','model','providers','provider:codex','chooseModel:4'],
    ['new:0','sessionExample','model','providers','provider:codex','chooseModel:4','effort:2','send','model']],
  '新建助手':[[],['botProviders'],['botProviders','botProvider:claude','botModels','botModel:2']].map(path=>['agents','team:0','addBot','agentExample',...path]),
  '项目':[['more'],['browse:0'],['browse:0','project:0']],
  '文件':[['browse:1'],['browse:1','fileInfo:0'],['browse:1','fileInfo:0','cite:0','newCitation:0']],
  '插件':[['browse:2'],['browse:2','pluginInfo:0'],['browse:2','segment:2']],
  '记忆':[['browse:3'],['browse:3','memoryInfo:1'],['browse:3','daily:1']],
  '自动化':[['browse:4'],['browse:4','taskInfo:0'],['browse:4','segment:2','taskInfo:4']],
  '消息跳转':[[],['exchange:0'],['exchange:1']].map(path=>['agents','team:0','chat:b00',...path]),
  '登录异常':[['boot:expired'],['boot:denied'],['boot:pending','boot:help']],
  '工具概览':[['browse:2'],['browse:3'],['browse:4']],
  '项目会话':[[],['project:0'],['project:0','chat:0']],
  '普通会话':[['view:1'],['new:-1'],['chat:9']],
  'Agents':[['agents'],['agents','team:0'],['agents','team:0','chat:b00']],
  '设备切换':[['devices'],['host:all'],['host:1']],
  '执行与审批':[['chat:2'],['chat:1'],['chat:10']],
  '团队协作':[['agents','team:0','chat:b00'],['agents','team:0','chat:b01','activity'],['agents','team:0','chat:b01','work']]
};
const theme=document.getElementById('theme');
let themeMode='dark';
const systemTheme=matchMedia('(prefers-color-scheme: dark)');
function setTheme(value){
  themeMode=value;
  const dark=value==='dark'||(value==='system'&&systemTheme.matches);
  document.documentElement.dataset.theme=dark?'dark':'light';
  theme.textContent=dark?'浅色':'深色';
  document.querySelectorAll('.appearanceValue small').forEach(el=>el.textContent=themeTitles[value]);
  document.querySelectorAll('.swatches button').forEach(el=>el.setAttribute('aria-pressed',el.dataset.do==='theme:'+value));
}
systemTheme.addEventListener('change',()=>{if(themeMode==='system')setTheme('system');});
theme.onclick=()=>setTheme(document.documentElement.dataset.theme==='dark'?'light':'dark');
let selected=0;
const scenes=document.querySelector('#scenes');
const compact=matchMedia('(max-width: 980px)');
function fit(){
  const scale=Math.min(1,(innerHeight-102)/876,compact.matches?1:(innerWidth-96)/1304);
  document.querySelector('main').style.setProperty('--scale',Math.max(.45,scale));
}
function board(index){
  selected=index;
  const labels=Object.keys(boards);
  scenes.innerHTML=labels.slice(0,7).map((b,i)=>`<button aria-pressed="${index===i}" data-board="${i}">${b}</button>`).join('')+
    `<select aria-label="其他场景"><option disabled ${index<7?'selected':''}>更多场景</option>${labels.slice(7).map((b,i)=>`<option value="${i+7}" ${index===i+7?'selected':''}>${b}</option>`).join('')}</select>`;
  document.querySelector('main').replaceChildren();
  const paths=Object.values(boards)[index];
  (compact.matches?[paths[0]]:paths).forEach(path=>phone(path));
  fit();
}
scenes.onchange=e=>board(+e.target.value);
scenes.onclick=e=>{if(e.target.matches('button'))board(+e.target.dataset.board);};
document.querySelector('#reset').onclick=()=>board(selected);
compact.addEventListener('change',()=>board(compact.matches?0:selected));
window.addEventListener('resize',fit);
const initialBoard={'#home':4,'#composer':7,'#provider':9,'#agent':10};
board(initialBoard[location.hash]??(compact.matches?0:9));
