// Static states mirror the Web Cloud handoff. No credentials, requests or tokens.
function bootArt(mode){
  const offline=mode==='offline', network=mode==='network';
  const center=network?'CloudOff':offline?'MonitorOff':mode==='pending'?'ExternalLink':
    mode==='expired'?'Clock3':mode==='denied'?'CircleX':mode==='connecting'?'Cloud':'Laptop';
  return `<div class="bootArt ${mode}" aria-hidden="true">
    <span>${icon(center,36)}</span>${offline||network||mode==='expired'||mode==='denied'?'':`<i>${icon(mode==='pending'?'KeyRound':mode==='connecting'?'Network':'Plus',16)}</i>`}
    </div>`;
}
const offlineSteps=['唤醒电脑，确认它已联网。','打开 Talos Desktop，确认已登录同一账号。'];
const addSteps=['在电脑上打开 Talos Desktop。','使用手机上的 Talos Cloud 账号登录，电脑会自动注册。'];
function guideSteps(items){
  return `<ol class="guideSteps">${items.map((s,i)=>`<li><b>${i+1}</b><span>${s}</span></li>`).join('')}</ol>`;
}
function startupView(stage,registered,available) {
  const primary=(action,label)=>`<button class="primary" data-do="${action}">${label}</button>`;
  const link=(action,label)=>`<button class="bootLink" data-do="${action}">${label}</button>`;
  const title=(name,detail)=>`<h1>${name}</h1><p>${detail}</p>`;
  const back=action=>`<div class="bootTop">${btn(action,'ChevronLeft','返回','round',24)}</div>`;
  const service=`<small class="cloudState">${dot}${endpoint}</small>`;
  const frame=(body,actions,head='')=>`<div class="scroll boot stage-${stage}">
    ${head}<div class="bootBody">${body}</div><div class="bootActions">${actions}</div></div>`;
  if(stage==='welcome'||stage==='logout'){
    return frame(`<div class="brandMark">${mark(99)}</div>${title('Talos',stage==='logout'?'已退出登录':'连接你的电脑，继续上次的工作。')}`,
      primary('boot:pending','使用 Talos Cloud 登录')+link('boot:signup','没有账号？创建账号')+
      `<small>${icon('Cloud',16)}${endpoint}</small>`);
  }
  if(stage==='pending'||stage==='signup'){
    const text=stage==='signup'?'在浏览器中创建账号':'在浏览器中确认登录';
    return frame(bootArt('pending')+title(text,'完成 Talos Cloud 授权后，返回这里继续。')+
      '<div class="authNote">原型演示 · 无需输入账号或密码</div>',
      primary('boot:connecting','已完成授权，继续')+link('boot:help','未能完成登录？'),back('boot:welcome'));
  }
  if(stage==='expired'||stage==='denied'){
    return frame(bootArt(stage)+title(stage==='expired'?'登录已过期':'未获得授权','请重新打开 Talos Cloud 登录。'),
      primary('boot:pending','重新登录'),back('boot:welcome'));
  }
  if(stage==='connecting'){
    return frame(bootArt(stage)+title('正在连接服务',endpoint)+'<div class="progressTrack"></div>',
      link('boot:welcome','取消'));
  }
  if(stage==='network'){
    return frame(bootArt(stage)+title('暂时无法连接服务','登录已完成。请检查手机网络，再试一次。')+
      `<div class="authNote">${endpoint}</div>`,
      primary('boot:connecting','重新连接')+link('boot:welcome','返回登录'));
  }
  if(stage==='empty'||stage==='offline'||stage==='add'){
    const offline=stage==='offline';
    return frame(bootArt(stage)+title(offline?'Studio PC 已离线':stage==='add'?'添加电脑':'还没有连接电脑',
      offline?'服务连接正常，请检查这台电脑。':'在电脑上完成以下两步，手机就能找到它。')+
      guideSteps(offline?offlineSteps:addSteps),
      primary(offline?'boot:recover':'boot:refresh',offline?'重新检查状态':'刷新电脑列表')+
      link(registered?'boot:picker':'boot:welcome',registered?'选择其他电脑':'换个账号登录')+service);
  }
  const device=i=>`<button class="bootDevice" data-do="${i<available?'enter:'+i:'boot:offline'}">
    ${glyph(i===0?'Laptop':'Monitor')}<span class="text"><b>${hosts[i]}</b><small>${i<available?dot+'在线':'离线 · 查看帮助'}</small></span>${icon('ChevronRight',17)}</button>`;
  return frame(`<div class="chooseHead">${title('选择电脑','会话和任务将在所选电脑上运行。')}</div>
      <div class="deviceCards">${hosts.slice(0,registered).map((_,i)=>device(i)).join('')}</div>
      ${link('boot:add',icon('Plus',18)+'添加电脑')}`,service,
    `<div class="bootTop"><span class="userAvatar">XJ</span>Xu Jiang${link('boot:welcome','切换账号')}</div>`);
}
