use aide_e2e::phone::{app_value, record};
use aide_e2e::*;
use mv1::QuotaRecoveryPolicy;

/// 工单 #293 跟进, 所有者 2026-12-18 裁定: the phone's switch for an agent's
/// auto-resume after its quota resets, through the phone's own core to a
/// real machine, as the app sets it: it reads the agent's whole policy
/// (protojson), changes only autoResumeOnReset in that JSON and sets it
/// back. The policy's other paths, as the desktop set them (fallback agents,
/// handing off, switching accounts with its risk acknowledged and when it
/// was turned on), come back exactly as they were; the machine's status says
/// the switch at once. What the phone read is recorded for the app's
/// AutoResumeSwitchTest (AIDE_ANDROID_AUTORESUME_RECORD names the file;
/// apps/android/app/src/test/resources/autoresume293-recorded.json holds one).
pub fn TestAndroidAutoResumeSwitch(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, st) = Phone::pixel(&w);
    let machine_id = st.local_machine_id;

    // The desktop's settings set the other paths first.
    let desktops = QuotaRecoveryPolicy {
        agent: "claude".into(),
        fallback_agents: strings(&["codex", "gemini"]),
        auto_handoff_fallback: true,
        auto_switch_account: true,
        auto_switch_risk_acknowledged: true,
        ..Default::default()
    };
    eventually(t, MINUTE, "the desktop's policy set through the phone's core", || {
        let policy = desktops.clone().into();
        let machine_id = machine_id.clone();
        let req = lv1::SetQuotaRecoveryPolicyRequest { machine_id, policy, ..Default::default() };
        phone.app.set_quota_recovery_policy(req).is_ok()
    });
    let get = || {
        let req = lv1::GetQuotaRecoveryPolicyRequest {
            machine_id: machine_id.clone(),
            agent: "claude".into(),
            ..Default::default()
        };
        let mut all = phone.app.get_quota_recovery_policy(req).or_fatal(t, "the policy").policies;
        if all.len() != 1 || all[0].agent != "claude" {
            fatal!(t, "policies read: {all:?}");
        }
        all.remove(0)
    };
    // As the app sets it (model/Resets.kt withAutoResume): the JSON it read, only autoResumeOnReset changed.
    let set = |read: &QuotaRecoveryPolicy, on: bool| {
        let mut policy = app_value(read);
        policy["agent"] = "claude".into();
        policy["autoResumeOnReset"] = on.into();
        let body = json!({"machineId": machine_id, "policy": policy});
        let a = phone.ask("SetQuotaRecoveryPolicy", &body.to_string());
        if a.status != 200 {
            fatal!(t, "set the switch: {} {}", a.status, a.text());
        }
    };
    let status = |what: &str, on: bool| {
        let mut m = None;
        eventually(t, MINUTE, &format!("the machine's status: auto-resume {what}"), || {
            m = phone.app.machine(&machine_id).filter(|m| {
                m.status.agents.iter().any(|a| {
                    let q = &a.quota_recovery;
                    a.name == "claude" && q.auto_switch_account && q.auto_resume_on_reset == on
                })
            });
            m.is_some()
        });
        app_value(&m)
    };

    let read = get();
    if read.auto_resume_on_reset || !read.auto_switch_enabled_at.is_set() || read.fallback_agents.len() != 2 {
        fatal!(t, "the desktop's policy as the phone reads it: {read:?}");
    }
    let off_machine = status("off", false);

    // On from the phone: the rest as read.
    set(&read, true);
    let got = get();
    let want = QuotaRecoveryPolicy { auto_resume_on_reset: true, ..read.clone() };
    if got != want {
        fatal!(t, "turned on from the phone:\n got {got:?}\nwant {want:?}");
    }
    let on_machine = status("on", true);

    // And off again, the same.
    set(&got, false);
    let back = get();
    if back != read {
        fatal!(t, "turned off from the phone:\n got {back:?}\nwant {read:?}");
    }
    status("off again", false);

    let read = mv1::GetQuotaRecoveryPolicyResponse { policies: vec![read], ..Default::default() };
    let doc = json!({"read": app_value(&read), "offMachine": off_machine, "onMachine": on_machine});
    record(t, "AIDE_ANDROID_AUTORESUME_RECORD", &doc);
}
