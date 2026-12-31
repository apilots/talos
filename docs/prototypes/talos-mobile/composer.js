// Illustrative Computer capabilities. Production uses the selected host's catalog.
const composerModels=[
  {name:'自动选择',levels:[]},
  {name:'GPT-5',levels:['低','中','高']},
  {name:'Claude Sonnet',levels:['中','高','最高']},
  {name:'轻量模型',levels:[],imagesOnly:true},
  {name:'GPT-5 Codex',levels:['低','中','高','极高']},
  {name:'Gemini Pro',levels:['低','高']},
  {name:'Claude Opus',levels:['中','高','最高']}
];
const accessChoices=[
  ['Shield','跟随电脑','当前为请求审批'],
  ['ShieldCheck','请求审批','额外权限由你逐次确认'],
  ['Sparkles','为我审批','自动允许安全操作，风险命令仍需确认'],
  ['ShieldAlert','完全访问','解除当前会话的沙箱限制']
];
function composeOptions(){
  return {provider:'kernel',model:0,effort:{1:1,2:0,4:1,5:0,6:1},access:0,files:[]};
}
function selectionLabel({model,effort}){
  if(!model)return '默认';
  const m=composerModels[model], level=m.levels[effort[model]];
  return m.name+(level?' · '+level:'');
}
function composerBar(c,config){
  const {access,files,provider}=config;
  const profile=providerProfiles[provider];
  const selected=selectionLabel(config);
  const summary=provider==='kernel'||selected.includes(profile.name)?selected:profile.name+(config.model?' · '+selected:' · 默认');
  const [symbol,name]=accessChoices[access];
  const staged=files.map((f,i)=>`<button data-do="removeFile:${i}" aria-label="移除 ${esc(f.name)}">${icon(f.glyph,16)}<span>${esc(f.name)}</span>${icon('X',14)}</button>`).join('');
  return `<div class="staged">${staged}</div><div class="composeTools">
    ${btn('attachment','Plus','添加','plain',23)}
    ${c.team!=null?btn('peers','UsersRound','联系团队成员','plain',20):''}
    <button class="model" data-do="model" aria-label="${c.fresh?'Agent Provider 和模型':'模型'}，${summary}">${providerIcon(provider,17)}<span>${summary}</span>${icon('ChevronDown',14)}</button>
    ${c.team!=null||!profile.access.length?'':`<button class="access a${access}" data-do="permission" aria-label="权限模式，${name}">${icon(symbol,19)}${access===3?'完全访问':''}</button>`}
    ${btn('send','ArrowUp','发送','send',21)}
  </div>`;
}
function modelChoices(config,locked,agent=false){
  const {model,effort}=config, current=composerModels[model];
  const choices=providerProfiles[config.provider].models.map(i=>{
    const m=composerModels[i];
    return `<button class="modelChoice" data-do="${agent?'botModel':'chooseModel'}:${i}" aria-pressed="${i===model}" ${locked?'disabled':''}>
    ${i===0?'默认':m.name}${m.imagesOnly?'<small>仅支持图片</small>':''}${i===model?icon('Check',19):''}</button>`;}).join('');
  const levels=current.levels.map((name,i)=>`<button data-do="${agent?'botEffort':'effort'}:${i}" aria-pressed="${i===effort[model]}" ${locked?'disabled':''}>${name}</button>`).join('');
  return choices+(levels?`<h3 class="composeLabel">推理强度</h3><div class="strength">${levels}</div>`:'')+
    (locked?'<p>任务进行中，结束后可更改配置。</p>':levels?'<p>推理强度越高，回复可能需要更长时间。</p>':'');
}
function addChoices(c,data,config,option){
  const limit=composerModels[config.model].imagesOnly;
  const actions=option('photo','Image','照片')+(limit?'<p>当前模型仅支持图片。</p>':
    option('upload','Paperclip','选择文件')+option('existing','FolderOpen','已有文件'));
  if(c.team!=null||c.state)return actions;
  const ongoing=c.fresh?[]:taskIndices(data,c).map(i=>data.tasks[i].kind);
  if(ongoing.includes('Goal'))return actions;
  return actions+'<h3 class="composeLabel">自动化</h3>'+
    (ongoing.length?'':option('mode:Goal','Target','Goal','持续推进一个目标'))+
    option('mode:Loop','Repeat2','Loop','每 30 分钟重复一次');
}
