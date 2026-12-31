// Demo totals are scoped to the selected computer, as in useProfileQuery.
function personalData(host) {
  return {
    policy:host?'steer':'queue',
    daily:host?[1840,2600,920,3840,1200,4580,2220]:[8240,12600,6280,18920,14260,21640,12380],
    earlierWeeks:host?[12400,22380,10420]:[63100,104850,73500],
    models:host?['Claude Sonnet','GPT-5']:['GPT-5','Claude Sonnet'],
    instructions:host?'设计稿使用简体中文。导出文件时，按页面名称建立目录。':'用中文讨论产品和设计。代码注释和技术文档使用英文。完成改动后，简要说明验证结果。'
  };
}
const numberText=value=>value.toLocaleString('en-US');
const sumValues=rows=>rows.reduce((total,n)=>total+n,0);
const followUps={queue:'排队发送',steer:'引导当前任务'};
const phoneAlerts=['需要审批或回复','任务完成'];
const themeTitles={dark:'深色',light:'浅色',system:'跟随系统'};
function personalHeader(title) {
  return `<div class="bar">${btn('back','ChevronLeft','返回','round',24)}<div class="center">${title}</div><span class="barSpace"></span></div>`;
}
function prefRow(action,symbol,title,value='',cls='') {
  return `<button class="prefRow ${cls}" data-do="${action}">${icon(symbol,20)}<span>${title}</span>
    <small>${esc(value)}</small>${icon('ChevronRight',15)}</button>`;
}
function computerPicker(i){
  return `<button class="prefHost" data-do="prefHost">${icon(i?'Monitor':'Laptop',16)}${hosts[i]}${icon('ChevronDown',14)}</button>`;
}
function profileView(prefs,avatar,online,ready) {
  const {computer}=prefs;
  const stats=prefs.nodes[computer];
  return `${personalHeader('个人中心')}
    <div class="scroll personal">
      <div class="identity">${avatar}<h2>Xu Jiang</h2><small>Talos Cloud · 演示账号</small></div>
      <button class="weekLink" data-do="usage">
        <span class="weekLabel">近 7 天用量 · ${hosts[computer]}${icon('ChevronRight',16)}</span>
        <span class="weekTotal"><span><b>${numberText(sumValues(stats.daily))}</b> Tokens</span>
        <span class="miniPlot" aria-hidden="true">${stats.daily.map(v=>`<i style="height:${v/Math.max(...stats.daily)*100}%"></i>`).join('')}</span></span>
      </button>
      <div class="prefGroup">
        ${prefRow('devices','Monitor','我的设备',online?ready+' 台在线':'状态未知')}
        ${prefRow('connection','Cloud','连接服务',online?'已连接':'已断开')}
        ${prefRow('settings','Settings','设置')}
      </div>
      <button class="signOut" data-do="askLogout">退出登录</button>
    </div>`;
}
function usageView(prefs) {
  const {computer,weekly,point}=prefs;
  const node=prefs.nodes[computer];
  const week=sumValues(node.daily);
  const series=weekly?[...node.earlierWeeks,week]:node.daily;
  const labels=weekly?['11/30','12/07','12/14','12/21']:['一','二','三','四','五','六','日'];
  const total=point===null?sumValues(series):series[point];
  const period=point===null?(weekly?'近 4 周':'近 7 天'):weekly?labels[point]+' 起的一周':'12 月 '+(21+point)+' 日';
  const dailyShares=computer?[.58,.55,.64,.76,.66,.46,.57]:[.55,.84,.52,.75,.89,.68,.71];
  const leadWeek=node.daily.reduce((n,v,i)=>n+Math.round(v*dailyShares[i]),0);
  const modelSeries=weekly?[...node.earlierWeeks.map((v,i)=>Math.round(v*dailyShares[i])),leadWeek]:
    series.map((v,i)=>Math.round(v*dailyShares[i]));
  const lead=point===null?sumValues(modelSeries):modelSeries[point];
  const ratio=lead/total;
  return `${personalHeader('用量详情')}<div class="scroll personal">
    <div class="usageTools">${computerPicker(computer)}
      <div class="periods">${['按天','按周'].map((t,i)=>`<button data-do="period:${i}" aria-pressed="${weekly===!!i}">${t}</button>`).join('')}</div>
    </div>
    <div class="usagePlot">
      <span>${period} · Tokens</span>
      <strong aria-live="polite">${numberText(total)}</strong>
      <div class="histogram">${series.map((value,i)=>`<button aria-pressed="${point===i}" aria-label="${weekly?labels[i]+' 起的一周':'周'+labels[i]} · ${numberText(value)} Tokens" data-do="point:${i}">
        <i style="height:${Math.round(128*value/Math.max(...series))}px"></i>${labels[i]}</button>`).join('')}</div>
    </div>
    <h3>模型用量</h3>
    <div class="modelShare"><i style="width:${ratio*100}%"></i></div>
    ${node.models.map((model,i)=>`<div class="modelUsage"><i></i>${model}<b>${numberText(i?total-lead:lead)}</b></div>`).join('')}
    <div class="usageCache">缓存读取<span>${numberText(Math.round(total*.31))} Tokens</span></div>
  </div>`;
}
function settingsView(prefs,online) {
  const {computer,alerts,nodes}=prefs;
  const count=alerts.filter(Boolean).length;
  return `${personalHeader('设置')}<div class="scroll personal">
    <h3>这台手机</h3>
    <div class="prefGroup">
      ${prefRow('appearance','Moon','外观',themeTitles[themeMode],'appearanceValue')}
      ${prefRow('alerts','Bell','通知',count===2?'已开启':count===1?phoneAlerts[alerts.indexOf(true)]:'已关闭')}
    </div>
    <div class="computerLabel"><h3>电脑设置</h3>${computerPicker(computer)}</div>
    <div class="prefGroup">
      ${prefRow('followUp','MessageSquarePlus','运行时追加消息',followUps[nodes[computer].policy])}
      ${prefRow('instructions','NotebookText','工作区指令','只读')}
    </div>
    <h3>账号</h3>
    <div class="prefGroup">
      ${prefRow('connection','Cloud','连接服务',online?'已连接':'已断开')}
      ${prefRow('profile','CircleUserRound','个人中心','Xu Jiang')}
    </div>
  </div>`;
}
function appearanceChoices() {
  return `<div class="swatches">${['light','dark','system'].map(t=>`<button data-do="theme:${t}" aria-pressed="${themeMode===t}">
      <span class="sample ${t}"><i></i><i></i><i></i></span>${themeTitles[t]}</button>`).join('')}</div>`;
}
function alertsBody(prefs){
  return `<p>选择在这台手机上接收哪些提醒。</p>${phoneAlerts.map((name,i)=>`<button class="noticeChoice" role="switch" aria-checked="${prefs.alerts[i]}" data-do="alert:${i}">${name}<i></i></button>`).join('')}
    <p>演示模式不会申请系统通知权限。</p>`;
}
function followUpBody(prefs,option){
  const node=prefs.nodes[prefs.computer];
  return `<p>${hosts[prefs.computer]} · 普通会话和项目会话</p>`+
    option('policy:queue','ListEnd',followUps.queue,'等当前任务结束后再发送',node.policy==='queue')+
    option('policy:steer','Send',followUps.steer,'把新消息补充给正在运行的任务',node.policy==='steer');
}
