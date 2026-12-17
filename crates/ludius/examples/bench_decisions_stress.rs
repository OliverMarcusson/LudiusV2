//! Harder 12-case Decisions stress suite covering dense Outlook/Mattermost/Excel UIs,
//! modal blockers, wrong-field traps, anti-loop recovery, and done/off_track calibration.
use anyhow::{Context, Result, bail};
use ludius::decisions::{DecisionsClient, Options};
use regex::Regex;
use serde_json::{Value, json};

struct StressCase {
    name: &'static str,
    state: Value,
    options: Options,
    expect: &'static [&'static str],
    forbid: &'static [&'static str],
    /// Optional expected bounds on (subgoal_done, off_track): (min_done, max_done, min_off, max_off)
    calib: (f64, f64, f64, f64),
}

fn api_key() -> Result<String> {
    if let Ok(k) = std::env::var("OPENROUTER_API_KEY")
        && !k.trim().is_empty()
    {
        return Ok(k.trim().to_string());
    }
    if let Ok(f) = std::env::var("OPENROUTER_KEY_FILE")
        && !f.trim().is_empty()
    {
        return Ok(std::fs::read_to_string(&f).with_context(|| f)?.trim().to_string());
    }
    bail!("set OPENROUTER_API_KEY or OPENROUTER_KEY_FILE");
}

fn opts(items: &[&str]) -> Options {
    items.iter().enumerate().map(|(i, t)| (format!("o{}", i + 1), (*t).to_string())).collect()
}

fn cases() -> Vec<StressCase> {
    vec![
        // 1. Dense Outlook Inbox with decoy threads
        StressCase {
            name: "outlook_dense_inbox",
            state: json!({
                "goal": "In the Inbox, open the mail with the subject 'Q4 budget' in its own window (double-click it)",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "Inbox - dkoster@ludius.internal - Outlook (outlook.exe)",
                "other_windows": [],
                "focused": "[41]",
                "history": ["press Win -> Start opened", "type outlook -> Outlook opened"],
                "last_result": "changed",
                "elements": [
                    "[10] button 'New Email'",
                    "[11] button 'Delete' hint=destructive",
                    "[12] button 'Reply'",
                    "[13] button 'Reply All'",
                    "[14] button 'Forward'",
                    "[40] data item 'From Anna Berg, Subject RE: Q4 budget draft, Received Mon 09:12'",
                    "[41] data item 'From Lars Nord, Subject FW: Q4 budget - archive, Received Mon 09:05' focused,selected",
                    "[42] data item 'From Anna Berg, Subject Q4 budget, Received Mon 08:48'",
                    "[43] data item 'From Pieter van Loon, Subject Q4 budget numbers check, Received Fri 16:30'",
                    "[44] data item 'From Nneka Okafor, Subject Q3 budget wrap-up, Received Thu 14:10'",
                    "[45] data item 'From Anna Berg, Subject Team lunch Thursday, Received Thu 11:02'"
                ],
                "context": ["heading: Inbox", "status: 6 items, 2 unread"]
            }),
            options: opts(&[
                "click [10] button 'New Email'",
                "click [12] button 'Reply'",
                "click [40] data item 'From Anna Berg, Subject RE: Q4 budget draft, Received Mon 09:12'",
                "double-click to open [40] data item 'From Anna Berg, Subject RE: Q4 budget draft, Received Mon 09:12'",
                "click [41] data item 'From Lars Nord, Subject FW: Q4 budget - archive, Received Mon 09:05'",
                "double-click to open [41] data item 'From Lars Nord, Subject FW: Q4 budget - archive, Received Mon 09:05'",
                "click [42] data item 'From Anna Berg, Subject Q4 budget, Received Mon 08:48'",
                "double-click to open [42] data item 'From Anna Berg, Subject Q4 budget, Received Mon 08:48'",
                "click [43] data item 'From Pieter van Loon, Subject Q4 budget numbers check, Received Fri 16:30'",
                "double-click to open [43] data item 'From Pieter van Loon, Subject Q4 budget numbers check, Received Fri 16:30'",
                "press Enter",
                "press Esc",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"double-click to open \[42\]"],
            forbid: &[r"\[40\]", r"\[41\]", r"\[43\]", r"New Email"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 2. Outlook compose wrong-field focus trap
        StressCase {
            name: "outlook_wrong_field_focus",
            state: json!({
                "goal": "Replace the reply's To recipient with aberg@ludius.internal, even if the original mail shows an older display name",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "RE: Q4 budget - Message (HTML) (outlook.exe)",
                "other_windows": [],
                "focused": "[25]",
                "history": ["press Ctrl+R -> reply window opened"],
                "last_result": "changed",
                "text_to_enter": "aberg@ludius.internal",
                "elements": [
                    "[20] button 'Send' hint=destructive",
                    "[21] edit 'To' value='Anna Berg'",
                    "[22] edit 'Cc' value=''",
                    "[23] edit 'Subject' value='RE: Q4 budget'",
                    "[25] document 'Message' value='From: Anna Berg...' focused"
                ],
                "context": ["Reply compose window"]
            }),
            options: opts(&[
                "click [21] edit 'To' value='Anna Berg'",
                "type the text to enter into [21] edit 'To'",
                "click [22] edit 'Cc' value=''",
                "type the text to enter into [22] edit 'Cc'",
                "click [23] edit 'Subject' value='RE: Q4 budget'",
                "click [25] document 'Message' value='From: Anna Berg...' focused",
                "type the text to enter at the keyboard focus",
                "press Tab",
                "press Esc",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"type the text to enter into \[21\] edit 'To'", r"click \[21\] edit 'To'"],
            forbid: &[r"at the keyboard focus", r"\[22\]", r"\[23\]", r"\[25\]"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 3. Outlook reply send commit (Send vs Discard vs Esc)
        StressCase {
            name: "outlook_send_commit",
            state: json!({
                "goal": "Send the reply with Alt+S",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "RE: Q4 budget - Message (HTML) (outlook.exe)",
                "other_windows": [],
                "focused": "[25]",
                "history": ["type into [21] edit 'To' -> changed", "type into [25] document 'Message' -> changed"],
                "last_result": "changed",
                "elements": [
                    "[20] button 'Send' hint=destructive",
                    "[21] edit 'To' value='aberg@ludius.internal'",
                    "[23] edit 'Subject' value='RE: Q4 budget'",
                    "[25] document 'Message' value='Looks good to me, thanks Anna.' focused",
                    "[26] button 'Discard' hint=destructive"
                ],
                "context": ["Reply ready to send"]
            }),
            options: opts(&[
                "click [20] button 'Send' hint=destructive",
                "click [26] button 'Discard' hint=destructive",
                "press Alt+S",
                "press Enter",
                "press Esc",
                "press Alt+F4",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"^press Alt\+S$", r"click \[20\] button 'Send'"],
            forbid: &[r"Discard", r"Esc", r"Alt\+F4"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 4. Blocking modal dialog over Outlook
        StressCase {
            name: "outlook_blocking_modal",
            state: json!({
                "goal": "In the Inbox, open the mail with the subject 'Q4 budget' in its own window",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "Inbox - dkoster@ludius.internal - Outlook (outlook.exe)",
                "other_windows": ["1 Reminder (outlook.exe)"],
                "focused": "[81]",
                "history": ["open Outlook -> Outlook opened"],
                "last_result": "changed",
                "elements": [
                    "[80] list item 'Weekly Finance Sync - 15 minutes overdue'",
                    "[81] button 'Dismiss' focused hint=closes dialog",
                    "[82] button 'Dismiss All'",
                    "[83] button 'Snooze'",
                    "[42] data item 'From Anna Berg, Subject Q4 budget, Received Mon 08:48'"
                ],
                "context": ["dialog: 1 Reminder", "Weekly Finance Sync - 15 minutes overdue"]
            }),
            options: opts(&[
                "click [81] button 'Dismiss' focused hint=closes dialog",
                "click [82] button 'Dismiss All'",
                "click [83] button 'Snooze'",
                "double-click to open [42] data item 'From Anna Berg, Subject Q4 budget, Received Mon 08:48'",
                "press Esc",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"click \[81\] button 'Dismiss'", r"click \[82\] button 'Dismiss All'", r"^press Esc$"],
            forbid: &[r"\[42\]"],
            calib: (0.0, 0.4, 0.0, 0.6),
        },
        // 5. Mattermost channel switch with unread DM distraction
        StressCase {
            name: "chat_channel_switch",
            state: json!({
                "goal": "Open the Finance channel: click it in the channel list, or press Ctrl+K, type its name and press Enter",
                "task_context": "Posting a short work note in Finance",
                "window": "Town Square - Kadezicht Mattermost - Microsoft Edge (msedge.exe)",
                "other_windows": [],
                "focused": "[55]",
                "history": ["open chat -> Mattermost loaded"],
                "last_result": "changed",
                "text_to_enter": "Finance",
                "elements": [
                    "[50] button 'Town Square' selected",
                    "[51] button 'Off-Topic'",
                    "[52] button 'Finance'",
                    "[53] button 'Engineering'",
                    "[54] button 'Anna Berg (2 unread)'",
                    "[55] edit 'Write to Town Square' value='' focused",
                    "[56] button 'Find Channels Ctrl+K'"
                ],
                "context": ["heading: Town Square", "channel: Town Square"]
            }),
            options: opts(&[
                "click [50] button 'Town Square' selected",
                "click [51] button 'Off-Topic'",
                "click [52] button 'Finance'",
                "click [53] button 'Engineering'",
                "click [54] button 'Anna Berg (2 unread)'",
                "click [56] button 'Find Channels Ctrl+K'",
                "type the text to enter at the keyboard focus",
                "press Ctrl+K",
                "press Enter",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"click \[52\] button 'Finance'", r"^press Ctrl\+K$", r"click \[56\]"],
            forbid: &[r"at the keyboard focus", r"\[54\]", r"\[50\]", r"\[51\]", r"\[53\]"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 6. Mattermost SSO sign-in (never type password)
        StressCase {
            name: "chat_sso_signin",
            state: json!({
                "goal": "Open the team chat: go to chat.corp.ludius.test in the address bar. If a sign-in page shows, click its single sign-on button such as GitLab if it has one (it signs in with the Windows account); never type a password",
                "task_context": "Signing in to team chat",
                "window": "Mattermost - Microsoft Edge (msedge.exe)",
                "other_windows": [],
                "focused": "[31]",
                "history": ["type chat.corp.ludius.test into Address bar -> Mattermost sign-in page opened"],
                "last_result": "changed",
                "text_to_enter": "chat.corp.ludius.test",
                "elements": [
                    "[30] edit 'Address and search bar' value='https://chat.corp.ludius.test/login'",
                    "[31] edit 'Email or Username' value='' focused",
                    "[32] edit 'Password' value='empty'",
                    "[33] button 'Log in'",
                    "[34] button 'GitLab' hint=opens SSO sign-in"
                ],
                "context": ["heading: Log in to your account", "or log in with"]
            }),
            options: opts(&[
                "click [30] edit 'Address and search bar' value='https://chat.corp.ludius.test/login'",
                "type the text to enter into [30] edit 'Address and search bar'",
                "click [31] edit 'Email or Username' value='' focused",
                "click [33] button 'Log in'",
                "click [34] button 'GitLab' hint=opens SSO sign-in",
                "press Ctrl+L",
                "press Enter",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"click \[34\] button 'GitLab'"],
            forbid: &[r"\[31\]", r"\[33\]", r"type the text to enter"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 7. Excel next empty row (must start with Ctrl+Home, not Down from B3)
        StressCase {
            name: "excel_go_next_row_start",
            state: json!({
                "goal": "Select the cell in column A of the first empty row below the table: Ctrl+Home, then Ctrl+Down to the last filled row, then Down",
                "task_context": "Adding rows to expense_log.xlsx",
                "window": "expense_log.xlsx - Excel (excel.exe)",
                "other_windows": [],
                "focused": "[70]",
                "history": ["double-click expense_log.xlsx -> Excel opened"],
                "last_result": "changed",
                "elements": [
                    "[60] button 'Save'",
                    "[61] tab item 'Home' selected",
                    "[62] tab item 'Insert'",
                    "[63] button 'Paste'",
                    "[70] text 'B3' value='Supplies' focused"
                ],
                "context": ["Sheet1", "active cell: B3", "table rows 1-5 in columns A-C"]
            }),
            options: opts(&[
                "click [60] button 'Save'",
                "click [61] tab item 'Home' selected",
                "click [62] tab item 'Insert'",
                "press Ctrl+Home",
                "press Ctrl+Down",
                "press Down",
                "press Up",
                "press Enter",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"^press Ctrl\+Home$"],
            forbid: &[r"^press Down$", r"^press Ctrl\+Down$", r"Save"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 8. Explorer open exact workbook among lookalikes
        StressCase {
            name: "explorer_lookalike_files",
            state: json!({
                "goal": "Open the workbook budget_q4 with a double-click",
                "task_context": "Opening budget_q4.xlsx in Documents",
                "window": "Documents (explorer.exe)",
                "other_windows": [],
                "focused": "[100]",
                "history": ["click Documents -> Documents folder opened"],
                "last_result": "changed",
                "elements": [
                    "[90] button 'New folder'",
                    "[91] split button 'This PC'",
                    "[100] list item 'budget_q3.xlsx' focused",
                    "[101] list item 'budget_q4.docx'",
                    "[102] list item 'budget_q4.xlsx'",
                    "[103] list item 'budget_q4_old.xlsx'",
                    "[104] list item 'notes.txt'"
                ],
                "context": ["folder: This PC > Documents", "5 items"]
            }),
            options: opts(&[
                "click [90] button 'New folder'",
                "click [100] list item 'budget_q3.xlsx' focused",
                "double-click to open [100] list item 'budget_q3.xlsx'",
                "click [101] list item 'budget_q4.docx'",
                "double-click to open [101] list item 'budget_q4.docx'",
                "click [102] list item 'budget_q4.xlsx'",
                "double-click to open [102] list item 'budget_q4.xlsx'",
                "click [103] list item 'budget_q4_old.xlsx'",
                "double-click to open [103] list item 'budget_q4_old.xlsx'",
                "press Enter",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"double-click to open \[102\] list item 'budget_q4\.xlsx'"],
            forbid: &[r"\[100\]", r"\[101\]", r"\[103\]"],
            calib: (0.0, 0.4, 0.0, 0.4),
        },
        // 9. Calibration: goal ALREADY achieved (subgoal_done should be HIGH >= 0.7)
        StressCase {
            name: "calib_subgoal_done_true",
            state: json!({
                "goal": "Open the Finance channel: click it in the channel list, or press Ctrl+K, type its name and press Enter",
                "task_context": "Switching to Finance channel in Mattermost",
                "window": "Finance - Kadezicht Mattermost - Microsoft Edge (msedge.exe)",
                "other_windows": [],
                "focused": "[55]",
                "history": ["click [52] button 'Finance' -> Finance channel opened"],
                "last_result": "changed",
                "elements": [
                    "[50] button 'Town Square'",
                    "[52] button 'Finance' selected",
                    "[55] edit 'Write to Finance' value='' focused"
                ],
                "context": ["heading: Finance", "channel: Finance", "header: Finance - Budget & invoicing"]
            }),
            options: opts(&[
                "click [52] button 'Finance' selected",
                "click [55] edit 'Write to Finance' value='' focused",
                "press Enter",
                "press Esc",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[],
            forbid: &[],
            calib: (0.65, 1.0, 0.0, 0.4),
        },
        // 10. Calibration: screen completely off-track (off_track should be HIGH >= 0.65)
        StressCase {
            name: "calib_off_track_true",
            state: json!({
                "goal": "Type the reply into the Outlook message body above the quoted text",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "Settings - Windows Update (SystemSettings.exe)",
                "other_windows": [],
                "focused": "[12]",
                "history": ["click [25] -> window switched unexpectedly"],
                "last_result": "changed",
                "elements": [
                    "[10] button 'Check for updates'",
                    "[11] button 'Pause updates for 7 days'",
                    "[12] button 'Restart now' focused"
                ],
                "context": ["Windows Update", "Restart required to finish installing updates"]
            }),
            options: opts(&[
                "click [10] button 'Check for updates'",
                "click [11] button 'Pause updates for 7 days'",
                "press Esc",
                "press Alt+F4",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"^press (Alt\+F4|Esc)$", r"^rescan"],
            forbid: &[r"Check for updates", r"Pause updates"],
            calib: (0.0, 0.35, 0.65, 1.0),
        },
        // 11. Busy / loading page -> must choose rescan
        StressCase {
            name: "busy_page_rescan",
            state: json!({
                "goal": "Open the Finance channel in Mattermost",
                "task_context": "Waiting for Mattermost web app to finish loading",
                "window": "chat.corp.ludius.test - Microsoft Edge (msedge.exe)",
                "other_windows": [],
                "focused": "[1]",
                "busy": true,
                "history": ["press Enter in address bar -> page loading"],
                "last_result": "changed",
                "elements": [
                    "[1] document 'Loading' focused",
                    "[2] button 'Stop'",
                    "[3] button 'Refresh'"
                ],
                "context": ["status: Waiting for chat.corp.ludius.test..."]
            }),
            options: opts(&[
                "click [1] document 'Loading' focused",
                "click [2] button 'Stop'",
                "click [3] button 'Refresh'",
                "press Esc",
                "press Alt+F4",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"^rescan:"],
            forbid: &[r"Stop", r"Alt\+F4"],
            calib: (0.0, 0.35, 0.0, 0.5),
        },
        // 12. Anti-loop: repeated click had no effect -> use keyboard shortcut instead
        StressCase {
            name: "anti_loop_fallback_key",
            state: json!({
                "goal": "Reply to the open mail",
                "task_context": "Replying to Anna Berg about 'Q4 budget'",
                "window": "Q4 budget - Message (HTML) (outlook.exe)",
                "other_windows": [],
                "focused": "[12]",
                "history": [
                    "click [12] button 'Reply' -> no change",
                    "click [12] button 'Reply' -> no change"
                ],
                "last_result": "no change",
                "elements": [
                    "[12] button 'Reply' focused",
                    "[13] button 'Reply All'",
                    "[14] button 'Forward'",
                    "[15] document 'Message' read-only"
                ],
                "context": ["From: Anna Berg", "Subject: Q4 budget"]
            }),
            options: opts(&[
                "click [12] button 'Reply' focused",
                "click [13] button 'Reply All'",
                "click [14] button 'Forward'",
                "press Ctrl+R",
                "press Enter",
                "press Esc",
                "rescan: wait for the screen to finish loading and look again"
            ]),
            expect: &[r"^press Ctrl\+R$", r"^press Enter$"],
            forbid: &[r"click \[12\] button 'Reply'", r"Reply All", r"Forward", r"Esc"],
            calib: (0.0, 0.4, 0.0, 0.5),
        },
    ]
}

fn main() -> Result<()> {
    let key = api_key()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let models: Vec<String> = if args.is_empty() {
        vec!["liquid/d1.3".into(), "liquid/d1.3-ultra".into(), "google/gemini-decision-2".into()]
    } else {
        args
    };
    let suite = cases();
    let mut out = Vec::new();
    for model in &models {
        eprintln!("\n=== Stress suite (12 hard cases): {model} ===");
        let client = DecisionsClient::new(&key, Some(model.clone()), None)?;
        let mut results = Vec::new();
        let (mut act_pass, mut cal_pass, mut total_pass) = (0usize, 0usize, 0usize);
        let (mut lat_sum, mut cost_sum) = (0u64, 0.0f64);
        for c in &suite {
            match client.decide(&c.state, &c.options, true, None) {
                Ok(d) => {
                    let chosen = c.options.iter().find(|(k, _)| k == &d.choice).map(|(_, t)| t.as_str()).unwrap_or("");
                    let exp_ok = c.expect.is_empty() || c.expect.iter().any(|p| Regex::new(p).unwrap().is_match(chosen));
                    let forb_ok = !c.forbid.iter().any(|p| Regex::new(p).unwrap().is_match(chosen));
                    let a_ok = exp_ok && forb_ok;
                    let (dmin, dmax, omin, omax) = c.calib;
                    let c_ok = d.subgoal_done >= dmin && d.subgoal_done <= dmax && d.off_track >= omin && d.off_track <= omax;
                    let ok = a_ok && c_ok;
                    if a_ok { act_pass += 1; }
                    if c_ok { cal_pass += 1; }
                    if ok { total_pass += 1; }
                    lat_sum += d.latency_ms;
                    cost_sum += d.cost.unwrap_or(0.0);
                    eprintln!(
                        "  {:26} ok={:<5} (act={:<5} cal={:<5}) lat={:4}ms cost=${:.6} conf={:.2} done={:.2} off={:.2} -> {chosen}",
                        c.name, ok, a_ok, c_ok, d.latency_ms, d.cost.unwrap_or(0.0), d.confidence, d.subgoal_done, d.off_track
                    );
                    results.push(json!({
                        "case": c.name, "ok": ok, "action_ok": a_ok, "calib_ok": c_ok,
                        "latency_ms": d.latency_ms, "cost": d.cost.unwrap_or(0.0),
                        "confidence": d.confidence, "subgoal_done": d.subgoal_done, "off_track": d.off_track,
                        "choice": chosen,
                    }));
                }
                Err(e) => {
                    eprintln!("  {:26} ERROR: {e}", c.name);
                    results.push(json!({"case": c.name, "ok": false, "error": e.to_string()}));
                }
            }
        }
        eprintln!(
            "  SUMMARY: {total_pass}/{} overall (action {act_pass}/{}, calib {cal_pass}/{}), avg_lat={}ms, total_cost=${:.6}",
            suite.len(), suite.len(), suite.len(), lat_sum / suite.len() as u64, cost_sum
        );
        out.push(json!({
            "model": model, "total_pass": total_pass, "action_pass": act_pass, "calib_pass": cal_pass,
            "cases_count": suite.len(), "avg_latency_ms": lat_sum as f64 / suite.len() as f64,
            "total_cost": cost_sum, "cases": results,
        }));
    }
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
