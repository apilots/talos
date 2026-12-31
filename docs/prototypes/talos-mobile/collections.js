// Each phone and computer owns an independent sample library.
const catalogs=[
  ['Folder','项目'],['Files','文件'],['Blocks','插件'],['Brain','记忆'],['Repeat2','自动化']
];
function collectionData(host) {
  const plugins=[
    ['Globe','网页搜索','搜索公开网页并整理出处。','插件',true,'在对话中查询公开信息。搜索关键词会发送给搜索服务。'],
    ['BookOpen','文档阅读','提取 PDF 的正文与表格。','插件',true,'读取对话中指定的文档，按页提取文本和表格。'],
    ['CodeXml','代码审查','检查提交中的潜在问题。','插件',false,'分析指定的文件改动，并给出带行号的修改建议。'],
    ['Palette','设计规范','检查配色、字号和间距。','插件',true,'根据项目的设计规范检查界面，列出需要复核的样式。'],
    ['Target','Goal','持续推进一个明确目标。','Skill',true,'在会话中选择 Goal，填写目标。可在自动化里查看进度。'],
    ['Repeat2','Loop','按间隔重复执行任务。','Skill',true,'在会话中指定要重复的工作和检查频率。'],
    ['Plug','GitHub','查看仓库、议题和拉取请求。','MCP',true,'使用此电脑上已配置的 GitHub 连接读取仓库信息。'],
    ['Braces','项目索引','检索项目代码与定义。','MCP',false,'在项目索引中查找文件和符号。']
  ].map(([glyph,name,summary,kind,enabled,body])=>({glyph,name,summary,kind,enabled,body}));
  const memories=[
    ['偏好','默认使用中文回复','讨论产品和设计时使用中文。代码注释和技术文档使用英文。','今天','高'],
    ['决定','移动端保留三个主入口','首页承载普通会话和项目会话，Agents 独立，其他工具收进第三个入口。','今天','高'],
    ['任务','复核小屏导航栏','重点检查 320 px 宽度和横屏切换时的按钮间距。','今天','中'],
    ['偏好','周报按自然周汇总','从周一开始统计提交，报告按天分组，并附上可下载的明细。','昨天','中'],
    ['事实','Talos 项目目录','主仓库保存在 ~/Projects/talos。','昨天','中'],
    ['事件','确认新应用图标','应用图标使用黑白女性肖像。','12 月 23 日','中']
  ].map(([kind,name,body,date,priority])=>({name,body,date,kind,priority}));
  const files=[
    ['NotebookText','会议纪要.md','4 KB','今天','项目周会\n\n本周完成登录页性能分析和小屏布局修复。\n\n下一步\n· 复核横屏时的按钮间距\n· 补齐移动端回归测试\n· 确认下周的发布时间'],
    ['FileSpreadsheet','提交明细.csv','1 KB','今天','日期,提交次数\n12-21,4\n12-22,8\n12-23,5\n12-24,12\n12-25,7\n12-26,4\n12-27,2'],
    ['FileText','更新日志.md','6 KB','昨天','本周更新\n\n优化移动端导航和消息列表，修复窄屏时操作按钮超出屏幕的问题。'],
    ['Braces','theme.json','2 KB','昨天','{\n  "background": "#090a0c",\n  "foreground": "#f1f1f3"\n}']
  ].map(([glyph,name,size,date,body])=>({glyph,name,size,date,body}));
  const tasks=[
    {kind:'Goal',name:'优化登录页加载速度',chat:1,info:'首屏脚本减少 80 kB，验证登录流程并记录结果。',state:'等待确认',detail:'等待授权更新依赖'},
    {kind:'Loop',name:'检查 CI 构建',chat:2,info:'检查最新构建，发现失败时汇总错误和复现步骤。',state:'已安排',detail:'每 30 分钟 · 下次 10:00'},
    {kind:'Goal',name:'补齐 API 示例',chat:3,info:'为新增的接口补充最小可用示例。',state:'已暂停',detail:'已完成 3 个示例'},
    {kind:'Goal',name:'整理本周提交',chat:0,info:'按天统计本周提交并导出明细。',state:'已完成',detail:'今天 09:41 · 42 次提交',ended:true},
    {kind:'内置',name:'记忆维护',info:'按原日程整理每日记忆，更新可供后续会话使用的内容。',state:'已安排',detail:'每天 03:00',last:'今天 03:00 · 成功'}
  ];
  if(host) {
    plugins.splice(1,3);
    files.splice(1);
    files[0].name='工作笔记.md';
    files[0].body='整理设计素材，导出图标并核对间距。';
    memories.splice(1);
    tasks.splice(0,4,{kind:'Goal',name:'导出图标资源',chat:24,info:'导出图标并核对命名。',state:'已完成',ended:true,detail:'今天 09:36 · 12 个图标'});
  }
  return {plugins,memories,files,tasks,filters:{}};
}

function segment(labels,selected){
  return `<div class="segments">${labels.map((t,i)=>`<button data-do="segment:${i}" aria-pressed="${i===selected}">${t}</button>`).join('')}</div>`;
}
function glyph(name) {
  return `<span class="glyph ${name}">${icon(name,21)}</span>`;
}
function entry(action,symbol,name,hint,state='',tone='') {
  return `<button class="entry" data-do="${action}">${glyph(symbol)}
    <span class="text"><b>${esc(name)}</b><small>${esc(hint)}</small></span>
    ${state?`<span class="tag ${tone}">${esc(state)}</span>`:''}${icon('ChevronRight',15)}</button>`;
}
const memorySymbols={偏好:'BookMarked',决定:'Lightbulb',事实:'BookOpen',任务:'ListChecks',事件:'CalendarDays'};
const taskSymbol=t=>({Goal:'Target',Loop:'Repeat2',内置:'Brain'})[t.kind];
const memoryKinds=['全部','偏好','决定','事实','任务','事件'];
const pluginTypes=['插件','Skill','MCP'];
const taskTabs=['未结束','已结束','内置任务'];
function collectionsPage(id,data,computer) {
  const name=catalogs[id][1];
  const {group,query}=data.filters[id];
  const right=id===0?btn('addProject','Plus','添加项目'):id===3?btn('filterMemory','ListFilter','筛选记忆'):id===4?btn('newTask','Plus','创建自动化'):'<span class="barSpace"></span>';
  return `<div class="bar">${btn('back','ChevronLeft','返回','round',24)}
    <div class="center">${name}<small>${dot}${esc(computer)}</small></div>${right}</div>
    <div class="collectionHead">
      ${id===4?'':`<label class="deviceSearch">${icon('Search',18)}<input type="search" aria-label="搜索${name}" placeholder="搜索${name}" value="${esc(query)}"></label>`}
      ${id===2?segment(pluginTypes,group):id===4?segment(taskTabs,group):id===3&&group?`<button class="clearKind" data-do="segment:0">${memoryKinds[group]} ${icon('X',15)}</button>`:''}
    </div>
    <div class="scroll records">${records(id,data)}</div>`;
}
function records(id,d) {
  const {group,query}=d.filters[id];
  const match=(...values)=>values.join(' ').toLowerCase().includes(query.trim().toLowerCase());
  const section=(name,body)=>body?'<h3>'+name+'</h3>'+body:'';
  let body='';
  if(id===0){
    const projects=d.projects.map((p,i)=>{
      const rows=d.chats.filter(c=>c.project===i);
      return match(p.name,p.path)?entry('project:'+i,'Folder',p.name,p.path,rows.length+' 个会话'):'';
    }).join('');
    body=section('我的项目',projects);
  }
  if(id===1||id===3){
    const files=id===1, items=files?d.files:d.memories;
    for(const date of new Set(items.map(item=>item.date))){
      body+=section(date,items.map((item,i)=>{
        if(date!==item.date||!match(item.name,item.body,item.kind)||(!files&&group&&item.kind!==memoryKinds[group]))return '';
        if(files)return entry('fileInfo:'+i,item.glyph,item.name,item.size+' · '+item.name.split('.').pop().toUpperCase());
        return entry('memoryInfo:'+i,memorySymbols[item.kind],item.name,item.kind+' · 重要性'+item.priority);
      }).join(''));
    }
  }
  if(id===2){
    body=section(group===1?'本地技能':'已安装',d.plugins.map((item,i)=>{
      if(item.kind!==pluginTypes[group]||!match(item.name,item.summary))return '';
      return entry('pluginInfo:'+i,item.glyph,item.name,item.summary,group===1?'只读':item.enabled?'已启用':'已停用',item.enabled&&group!==1?'mint':'');
    }).join(''));
  }
  if(id===4){
    const tasks=d.tasks.map((t,i)=>{
      if((t.kind==='内置'?2:t.ended?1:0)!==group)return '';
      return entry('taskInfo:'+i,taskSymbol(t),t.name,t.kind+' · '+t.detail,t.state,t.state==='等待确认'?'amber':t.state==='已安排'||t.state==='进行中'?'mint':'');
    }).join('');
    body=section(group===2?'此电脑的维护任务':'会话任务',tasks);
  }
  return body||`<p class="empty">${query?'没有匹配的结果':id===4?'这里暂无任务':'暂无内容'}</p>`;
}
function taskActions(t,i,computer,inChat=false){
  const builtin=t.kind==='内置';
  const paused=t.state==='已暂停';
  const control=(op,label,symbol)=>`<button class="secondary" data-do="${op}:${i}">${icon(symbol,17)}${label}</button>`;
  return `<div class="actor">${glyph(taskSymbol(t))}<div><b>${t.kind} · ${t.state}</b><small>${computer}</small></div></div>
    <p class="description">${esc(t.info)}</p>
    <div class="noteLine">${icon('Clock3',17)}${esc(t.detail)}</div>
    ${builtin?`<p>最近运行 · ${t.last}</p>`:inChat?'':control('returnChat','回到会话','MessageCircle')}
    ${t.ended?'':t.kind==='Loop'?control('stopLoop','停止循环','Square'):control('toggleTask',paused?'继续':'暂停',paused?'Play':'Pause')}
    ${builtin?control('runTask','执行一次','RotateCw'):''}`;
}
