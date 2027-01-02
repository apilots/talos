use super::*;
use crate::{AcpAuthAccount, AcpProviderInspector};
use agent_client_protocol::AcpAgentConfig;
use talos_run_control::{ActiveRunControl, RunControlScope};
use talos_types::AgentBillingMode;

struct TestInspector;

impl AcpProviderInspector for TestInspector {
    fn billing_mode(&self, account: AcpAuthAccount<'_>) -> Option<AgentBillingMode> {
        if account.different_label && account.kind != Some("gateway") {
            return None;
        }
        match (account.kind, account.plan) {
            (Some("account"), Some("pro")) => Some(AgentBillingMode::Subscription),
            (Some("api_key" | "gateway"), _) => Some(AgentBillingMode::ApiKey),
            (None, _) if account.label == "ChatGPT Plus" => Some(AgentBillingMode::Subscription),
            _ => None,
        }
    }
}

#[tokio::test]
async fn v2_billing_uses_only_the_current_active_account_and_redacts_identity() {
    let script = r#"
import json, sys
def send(**msg):
    print(json.dumps({'jsonrpc':'2.0', **msg}), flush=True)
active = {'label':'Example','active':True,'email':'private@example.com','organization':'private'}
inactive = {'label':'Custom model gateway','active':False}
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get('method'), req.get('id')
    if method == 'initialize':
        send(id=rid, result={'protocolVersion':2,'info':{'name':'fixture','version':'1'},
                             'capabilities':{'auth':{'status':{}},'session':{},'quota':{}}})
        statuses = iter([
            ('authenticated', [inactive, dict(active,label='ChatGPT Plus')], None),
            ('authenticated', [dict(active,label='ChatGPT Plus')], 'gateway'),
            ('authenticated', [dict(active,label='ChatGPT Plus')], None),
            ('authenticated', [inactive, active], 'account'),
            ('authenticated', [active], None),
            ('authenticated', [dict(active,label='Changed')], None),
            ('authenticated', [active,dict(inactive,active=True)], 'account'),
            ('authenticated', [inactive], None),
            ('unauthenticated', [active], 'gateway'),
            ('authenticated', [dict(active,label='ChatGPT Plus')], None),
            ('not_required', [], 'gateway'),
            ('authenticated', [dict(active,label='ChatGPT Plus')], 'clear'),
            ('unknown', [], 'delayed'),
            ('authenticated', [active], None),
            ('unauthenticated', [], None),
        ])
        fail_quota = False
    elif method == 'quota/status':
        if fail_quota:
            send(id=rid, error={'code':-32603,'message':'quota offline'})
        else:
            send(id=rid, result={'pools':[]})
    elif method == 'auth/status':
        state, accounts, kind = next(statuses)
        if kind == 'clear':
            send(method='_auth/status_update', params={'authStatus':{'kind':False}})
        elif kind == 'delayed':
            fail_quota = True
            send(id=rid, result={'state':state,'accounts':accounts})
            send(method='_auth/status_update', params={'authStatus':{'kind':'api_key','label':'Example'}})
            continue
        elif kind:
            send(method='_auth/status_update', params={'authStatus':{
                'kind':kind,'label':'Example','account':{'plan':'pro','email':'private@example.com'}}})
        send(id=rid, result={'state':state,'accounts':accounts})
        if kind == 'account':
            # This update belongs to the next read, even with the same label.
            send(method='_auth/status_update', params={'authStatus':{'kind':'api_key','label':'Example'}})
"#;
    let control = ActiveRunControl::new(RunControlScope::SessionOperation {
        session_id: "billing".into(),
        operation_id: "status".into(),
    });
    let launch = AcpAgentConfig::new("python3").args(["-c", script]);
    let connection = crate::connection::Connection::start_for_test(launch, false, false, &control)
        .await
        .unwrap();
    let handle = connection.handle().unwrap();
    for expected in [
        Some(AgentBillingMode::Subscription),
        Some(AgentBillingMode::ApiKey),
        Some(AgentBillingMode::ApiKey),
        Some(AgentBillingMode::Subscription),
        Some(AgentBillingMode::ApiKey),
        None,
        None,
        None,
        None,
        Some(AgentBillingMode::Subscription),
        Some(AgentBillingMode::ApiKey),
        Some(AgentBillingMode::Subscription),
        Some(AgentBillingMode::ApiKey),
    ] {
        let result = status(&handle, &TestInspector, false).await.unwrap();
        assert_eq!(result.billing_mode, expected);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("private"));
        assert!(!json.contains("Example"));
    }
    let signed_out = status(&handle, &TestInspector, true).await.unwrap();
    assert_eq!(
        signed_out.authentication,
        Some(AgentAuthenticationState::Unauthenticated)
    );
    assert_eq!(signed_out.billing_mode, None);
    assert_eq!(signed_out.quota, None);
    connection.shutdown().await.unwrap();
}
