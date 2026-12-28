// All records below are local examples. An action is owned by one conversation or Work.
const taskTitle = '修复小屏导航栏错位';
const reviewCommand = 'pnpm exec playwright test navigation.spec.ts --project=mobile';
const updateCommand = 'pnpm update vite --latest';
const workStatus = {pending:'待确认', allowed:'已完成', denied:'已拒绝', stopped:'已停止'};

function setupTeam(data) {
  const [milo,nova,,kai]=data.bots[0];
  data.work={state:'pending', owner:nova, leader:milo};
  milo.prompt='让 Nova 修复小屏导航栏错位，找 Kai 复核一下。';
  milo.preview='Nova 需要你确认一次测试。';
  nova.time='09:38';
  kai.time='09:36';
  nova.preview='等待批准移动端回归测试。';
  kai.preview='已反馈窄屏下的间距问题。';
  const event=(from,to,time,note)=>({from,to,time,note});
  data.exchanges=[
    event(milo,nova,'09:32','请修复 320 px 屏幕下的导航栏错位，改好后交给 Kai 复核。'),
    event(milo,kai,'09:32','请协助 Nova 复核导航栏，重点看小屏和横屏。'),
    event(nova,kai,'09:34','按钮间距已调整，请复核窄屏布局。'),
    event(kai,nova,'09:36','图标位置正确。建议补测横屏切换。'),
    event(kai,milo,'09:37','小屏布局已复核，横屏切换还需要补测。'),
    event(nova,milo,'09:38','已补充横屏用例，等待确认是否运行测试。')
  ];
  milo.delivery=[0,1];
  nova.delivery=[2];
  kai.delivery=[3];
}

function resolveWork(data,decision) {
  const w=data.work;
  if(w?.state!=='pending')return;
  w.state=decision;
  const approved=decision==='allowed';
  w.result=approved?'移动端回归测试 12 项全部通过。':
    decision==='denied'?'已拒绝运行测试，布局改动尚未验证。':'任务已停止，测试没有运行。';
  w.owner.time=w.leader.time='刚刚';
  w.owner.preview=w.result;
  w.leader.preview=w.result;
  data.exchanges.push({from:w.owner,to:w.leader,note:w.result,time:'刚刚'});
}

function workLink(w) {
  const pending=w.state==='pending';
  return `<button class="workLink" data-do="work">${face(w.owner.color,35)}
    <span class="text"><b>Nova · 移动端回归测试</b>
    <small class="${pending?'amber':''}">${pending?'待确认 · 请求运行命令':workStatus[w.state]+' · 查看任务'}</small></span>${icon('ChevronRight',17)}</button>`;
}

function agentReply(c,data) {
  const w=data.work;
  if(w&&(c===w.leader||c===w.owner)){
    const message=c===w.leader?'窄屏布局已修复。还需要运行一次回归测试，验证横屏切换。':'我调整了窄屏间距，已按 Kai 的建议补上横屏测试。';
    return `<p>${w.result?'窄屏布局已修复。'+w.result:message}</p>${workLink(w)}`;
  }
  return `<p>${esc(c.previewOriginal??c.preview)}</p>`;
}

function activityBody(c,data) {
  const events=data.exchanges.map((e,index)=>({...e,index})).filter(e=>e.from===c||e.to===c);
  const w=data.work;
  const last=events.at(-1);
  const contact=last?.from===c?last.to:last?.from;
  const sharesTask=w&&(c===w.owner||c===w.leader);
  return `<div class="actor">${face(c.color,42)}<div><b>${esc(c.title)}</b><small>${teams[c.team][0]} · ${esc(c.role)}</small></div></div>
    ${sharesTask?workLink(w):''}
    <div class="exchangeList">${events.map(({from,to,time,index})=>`<button data-do="exchange:${index}" class="exchange">
      ${face(from.color,31)}
      <span><span class="route"><b>${esc(from.title)}</b>${icon('ArrowRight',14)}<b>${esc(to.title)}</b><small>${time}</small></span>
      </span>${icon('ChevronRight',15)}</button>`).join('')||'<p>暂时没有协作记录。</p>'}</div>
    ${contact&&c!==w?.owner?`<button class="participant" data-do="chat:${contact.id}">${face(contact.color,27)}与 ${esc(contact.title)} 对话${icon('ChevronRight',16)}</button>`:''}
    <button class="secondary" data-do="peers">${icon('UsersRound',18)}联系团队成员</button>`;
}

function decisionBox({title,scope,command,reason,action='',result}) {
  return `<section class="permit">
    <div class="permitTitle">${icon('ShieldCheck',19)}${title}</div>
    <small>${esc(scope)}</small><code>${esc(command)}</code>
    ${result?`<p class="receipt">${esc(result)}</p>`:`<p>${reason}</p>
    <div class="choices"><button data-do="${action}deny">拒绝</button><button class="primary" data-do="${action}allow">允许一次</button></div>`}
  </section>`;
}

function workPage(w,host,header) {
  const done=w.state!=='pending';
  return `${header('任务详情','workInfo')}
    <div class="scroll workPage">
      <div class="actor">${face(w.owner.color,42)}<div><b>Nova</b><small>研发团队 · ${esc(host)}</small></div>
      <span class="${done?'':'amber'}">${workStatus[w.state]}</span></div>
      <h2>${taskTitle}</h2>
      <p>验证导航栏在 320 px 宽度和横屏下的显示。</p>
      ${decisionBox({title:'运行移动端回归测试',scope:host+' · ~/Projects/talos',command:reviewCommand,
        reason:'需要在沙箱外启动本地浏览器，测试会写入截图和报告。',action:'work-',result:w.result})}
      ${done?`<button class="secondary" data-do="owner">查看 Nova 的对话${icon('ChevronRight',16)}</button>`:
        '<button class="cancelWork" data-do="work-stop">停止这项任务</button>'}
    </div>`;
}

// Standard conversations expose inspectable public tool calls and results.
function sessionTrace(c) {
  const rows={
    0:[
      ['Terminal','读取本周提交','git log --since="2026-12-21" --oneline','42 条提交记录'],
      ['ChartNoAxesColumn','按日期统计','按本地日期分组','周一至周日 · 4 / 8 / 5 / 12 / 7 / 4 / 2'],
      ['FileText','导出提交明细','提交明细.csv','已写入 7 行数据']
    ],
    1:[
      ['FileSearch','检查构建配置','vite.config.ts · package.json','发现登录页兼容脚本。'],
      ['Terminal','分析首屏资源','pnpm build --mode analyze','旧版构建插件额外注入 86 kB 脚本。']
    ],
    2:[
      ['FileSearch','读取构建日志','build.log · 第 62 行','导航栏在 320 px 宽度下出现溢出。'],
      ['Terminal','复现失败用例','pnpm test navigation','1 项失败 · 右侧按钮超出边界。'],
      ['FileText','调整导航栏间距','src/ui/navigation.css','- gap: 16px\n+ gap: clamp(6px, 2vw, 16px);'],
      ['Terminal','运行回归测试',reviewCommand,c.decision?'已停止 · 8 项通过，4 项未执行。':'8 / 12 项通过 · 正在检查横屏布局…']
    ],
    10:[
      ['FileSearch','读取会议记录','会议纪要.md','项目周会 · 6 位参会人'],
      ['ListChecks','提取决策和待办','按负责人和截止日期归类','3 项决策 · 5 项待办 · 1 项未指定负责人']
    ]
  }[c.id];
  if(!rows)return '';
  if(c.id===1&&c.decision==='allow')rows.push(['Terminal','更新依赖',updateCommand,'已更新 package.json 和锁文件。']);
  const active=c.state==='running';
  const caption=active?'执行中 · 8 / 12 项通过':c.decision==='stop'?'已停止':c.state==='waiting'?'等待确认':c.state==='question'?'等待回复':c.decision==='deny'?'已拒绝':'执行完成';
  const elapsed={0:'6 秒',1:'18 秒',2:'1 分 26 秒',10:'4 秒'}[c.id];
  return `<details class="trace" ${active?'open':''}>
    <summary>${icon(active?'Activity':'Clock3',16)}${caption} · ${elapsed}${icon('ChevronDown',15)}</summary>
    <div class="steps">${rows.map(([symbol,title,command,out],i)=>`<details ${active&&i===rows.length-1?'open':''} class="step ${active&&i===rows.length-1?'live':''}">
      <summary>${icon(symbol,16)}<span>${title}</span>${icon('ChevronRight',14)}</summary>
      <code>${esc(command)}</code><p>${esc(out)}</p></details>`).join('')}</div></details>`;
}
function sessionReply(c,host) {
  if(c.id===1)return `<p>旧版插件让登录页多加载了 86 kB 脚本。更新依赖后可移除这段兼容代码。</p>
    ${decisionBox({title:'允许更新依赖吗？',scope:host+' · ~/Projects/talos',command:updateCommand,
      reason:'会从软件源下载依赖并修改 package.json 和锁文件，可能影响其他页面。',result:c.decision?c.previewOriginal:null})}`;
  if(c.id===2&&c.state==='running')return `<button class="stopRun" data-do="stop">${icon('Square',14)}停止执行</button>`;
  if(c.id===10)return c.choice?`<p>${esc(c.previewOriginal)}</p><button class="file" data-do="minutes">${icon('FileText')}周会待办.md${icon('ChevronRight',15)}</button>`:
    `<div class="question"><b>有一项待办还没有负责人，怎么处理？</b>
      <p>“确认下周的发布时间”</p>
      <button data-do="answer:keep">标为待认领${icon('ChevronRight',16)}</button>
      <button data-do="answer:skip">先不列入清单${icon('ChevronRight',16)}</button></div>`;
  return `<p>${esc(c.previewOriginal??c.preview)}</p>`;
}

// Delivery indices remain stable because the sample log is append-only.
// A receipt links to one public exchange, never to a user's private chat with a peer.
function sentTo(data,ids) {
  if(!ids?.length)return '';
  return `<div class="sentTo">已发给 ${ids.map(id=>{
    const person=data.exchanges[id].to;
    return `<button data-do="exchange:${id}">${face(person.color,24)}<span>${esc(person.title)}</span></button>`;
  }).join('')}</div>`;
}
function exchangePage(data,id,member,computer) {
  const ref=data.exchanges[id], peer=ref.from===member?ref.to:ref.from;
  const name=c=>`<span>${face(c.color,25)}<b>${esc(c.title)}</b></span>`;
  const messages=data.exchanges.map(({from,to,time,note},i)=>{
    if(!((from===member&&to===peer)||(from===peer&&to===member)))return '';
    return `<article class="peerPost" ${id===i?'tabindex="-1" data-anchor="true"':''}>
      <div>${face(from.color,29)}<b>${esc(from.title)}</b><small>${time}</small></div>
      <p>${esc(note)}</p></article>`;
  }).join('');
  return `<div class="bar duoBar">${btn('back','ChevronLeft','返回','round',24)}
    <div class="duo">${name(member)}${icon('ArrowLeftRight',16)}${name(peer)}</div></div>
    <div class="scroll thread"><div class="time">${teams[member.team][0]} · ${computer}</div>${messages}</div>
    <div class="foot"><button class="projectCompose" data-do="openPeer:${peer.id}">${face(peer.color,26)}<span>与 ${esc(peer.title)} 单独对话</span>${icon('ChevronRight',15)}</button></div>`;
}
