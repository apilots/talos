import json,os,subprocess,uuid
from pathlib import Path
import fixture
from e2e_net import MACOS_BROWSER_FLAGS, JsonFixtureHandler, start_http_server
from lifecycle import own_process
from native_engine import owned_chrome, stop_owned
from native_panel import exercise_panel
ROOT=Path(__file__).resolve().parents[3]
class Page(JsonFixtureHandler):
 def do_GET(self):
  if self.path=='/report.csv':
   self.send_bytes(200,b'name,value\ncomputer,1\n','text/csv',headers={'Content-Disposition':'attachment; filename="report.csv"'});return
  html=b'''<title>Native Computer fixture</title><input name="name"><button onclick="document.querySelector('p').textContent='Hello '+document.querySelector('input').value">Submit</button><p>Ready</p><input id="upload" type="file" onchange="document.querySelector('#uploaded').textContent=this.files[0].name"><p id="uploaded"></p><a href="/report.csv">Download</a><script>window.fixtureInputs=[];for(const type of ['input','click','keydown'])document.addEventListener(type,event=>window.fixtureInputs.push({type,target:event.target.tagName,x:event.clientX,y:event.clientY}));</script>'''
  self.send_bytes(200,html,'text/html')
page, _, page_port = start_http_server(Page)
browser_page_url=f'http://127.0.0.1:{page_port}/'
mock = fixture.start_model_fixture(browser_page_url=browser_page_url)
mock_port = mock.port
home=Path(os.environ['TALOS_E2E_TMP_ROOT'])/('mcp-home-'+uuid.uuid4().hex[:8]);home.mkdir()
config=fixture.config(home,fixture.free_port(),mock_port)
config['gateway']['auth']=False
config['connections']={'base_url':'https://127.0.0.1:'+str(fixture.free_port()), 'trusted_ca_file':None, 'registration':None}
conf=home/'talos.json';conf.write_text(json.dumps(config))
env={k:os.environ[k] for k in ['PATH','TMPDIR','SYSTEMROOT','DISPLAY','XAUTHORITY','XDG_RUNTIME_DIR'] if k in os.environ}
env.update(HOME=str(home),TALOS_HOME=str(home),TALOS_CONFIG=str(conf),TALOS_RESOURCE_DIR=str(ROOT),TALOS_SCENARIO_REPORT_DIR=str(fixture.REPORT),TALOS_APP_SERVER_BIN=os.environ.get('TALOS_E2E_APP_SERVER_BIN',str(ROOT/'talos-rs/target/debug/app-server')))
env['TALOS_E2E_BROWSER_PAGE_URL']=browser_page_url
electron=ROOT/'talos-app/desktop/node_modules/electron/dist/Electron.app/Contents/MacOS/Electron'
if not electron.exists():electron=ROOT/'talos-app/desktop/node_modules/electron/dist/electron'
result_file=fixture.REPORT/'native-mcp-acceptance.json';result_file.unlink(missing_ok=True)
try:
 exercise_panel(home, electron, env, mock)
 with owned_chrome(fixture.REPORT, home, env):
  native=subprocess.Popen([str(electron), *MACOS_BROWSER_FLAGS, str(Path(os.environ['TALOS_E2E_NATIVE_ROOT'])/'mcp-dist')],env=env,start_new_session=True)
  own_process(native)
  try:
   if native.wait(timeout=210):raise RuntimeError('Desktop MCP acceptance failed')
  finally:stop_owned(native)
  assert result_file.exists(),'Electron exited before completing native MCP acceptance'
  result=json.loads(result_file.read_text())
  assert result['status']=='passed' and result['selectedPreparedChromeAfterResume'],result
  for mode in ('managed','connected'):
   assert result['modes'][mode]['status']=='passed',result
   assert (fixture.REPORT/result['modes'][mode]['pageScreenshot']).is_file(),result
finally:page.shutdown();mock.close()
