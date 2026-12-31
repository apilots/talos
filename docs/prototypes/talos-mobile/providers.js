// Synthetic catalogs model the two creation paths. Brand assets come from Web.
const providerProfiles={
  kernel:{name:'Talos',models:[0,1,2,3],access:[0,1,2,3]},
  codex:{name:'Codex',models:[0,1,4],access:[0,1,3]},
  antigravity:{name:'Antigravity',models:[0,5],access:[]},
  claude:{name:'Claude Code',models:[0,2,6],access:[0,1]},
  pi:{name:'Pi',models:[0],access:[]}
};
const providerArt={
  codex:'../../../talos-app/web/src/features/agents/assets/codex.svg',
  claude:'../../../talos-app/web/src/features/agents/assets/anthropic.svg',
  antigravity:'../../../talos-app/web/src/features/agents/assets/antigravity.svg',
  pi:'../../../talos-app/web/src/features/agents/assets/pi.svg'
};
const availableProviders=host=>host===0?Object.keys(providerProfiles):host===1?['kernel','claude']:['kernel'];
function providerIcon(kind,size=23){
  return kind==='kernel'?mark(size):`<img data-brand="${kind}" src="${providerArt[kind]}" width="${size}" height="${size}" alt="">`;
}
function providerLine(kind,action){
  const body=`<span>Agent Provider</span>${providerIcon(kind)}<b>${providerProfiles[kind].name}</b>`;
  return action?`<button class="providerLine" data-do="${action}">${body}${icon('ChevronRight',16)}</button>`:
    `<div class="providerLine fixed">${body}${icon('LockKeyhole',15)}</div>`;
}
function providerList(kind,host,action){
  return `<div class="providerList">${availableProviders(host).map(id=>`<button class="modelChoice" data-do="${action}:${id}" aria-pressed="${kind===id}">
    ${providerIcon(id,28)}${providerProfiles[id].name}${kind===id?icon('Check',19):''}</button>`).join('')}</div>
    <p>${hosts[host]} · 创建后无法更换</p>`;
}
function resetProvider(config,kind,host){
  if(!availableProviders(host).includes(kind)||kind===config.provider)return;
  Object.assign(config,composeOptions(),{provider:kind,files:config.files});
}
function agentForm(form,host){
  return `<p>${hosts[host]}</p><label>助手名称<input aria-label="助手名称" maxlength="64" value="${esc(form.name)}" placeholder="输入名称"></label>
    <label>团队<select aria-label="团队">${teams.slice(0,host?1:teams.length).map(([name],i)=>`<option value="${i}" ${form.team===i?'selected':''}>${name}</option>`).join('')}</select></label>
    <div class="agentDefaults">${providerLine(form.defaults.provider,availableProviders(host).length>1?'botProviders':null)}
    <button class="providerLine" data-do="botModels"><span>默认模型</span><b>${selectionLabel(form.defaults)}</b>${icon('ChevronRight',16)}</button></div>
    <button class="primary" data-do="saveBot">创建助手</button>`;
}
