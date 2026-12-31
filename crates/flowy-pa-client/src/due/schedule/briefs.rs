//! One workspace-owned brief routine, projected as dailyBrief occurrences
//! so the existing calendar, period ledger and IPC can all use the same ids.
use super::*;
use flowy_pa_harness::AppTx;
use serde_json::{Value, json};

const CONFIG: &str = "brief/routine";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Routine {
    ids: [String; 2],
    count: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    settings: (bool, u64),
    routine: Option<Routine>,
    saved: Vec<Schedule>,
}
fn read(tx: &AppTx<'_>) -> Result<Snapshot, String> {
    let settings = super::super::read_settings(tx)?;
    let routine = tx
        .get(CONFIG)?
        .map(|raw| {
            serde_json::from_str::<Routine>(&raw)
                .map_err(|_| "invalid brief configuration")
        })
        .transpose()?;
    let mut saved = vec![];
    if let Some(r) = &routine {
        if r.count > 2 || r.ids[0] == r.ids[1] {
            return Err("invalid brief slots".into());
        }
        for id in &r.ids {
            let Some(raw) = tx.get(&key(id))? else { break };
            let slot = read_row((key(id), raw))?;
            if slot.plan.purpose != Purpose::DailyBrief {
                return Err("invalid brief binding".into());
            }
            saved.push(slot);
        }
        if saved.len() < r.count {
            return Err("missing brief schedule".into());
        }
    }
    Ok(Snapshot {
        settings,
        routine,
        saved,
    })
}
pub(crate) fn snapshot(h: &Harness) -> Result<Snapshot, String> {
    h.app_store(SPACE)?.transaction(read)
}
fn canonical(mut times: Vec<String>) -> Result<Vec<String>, String> {
    times.sort();
    if !(1..=2).contains(&times.len())
        || times.iter().enumerate().any(|(i, s)| {
            s.len() != 5
                || !s.bytes().enumerate().all(|(j, c)| {
                    if j == 2 {
                        c == b':'
                    } else {
                        c.is_ascii_digit()
                    }
                })
                || s.parse::<Time>().is_err()
                || (i == 0) != (s.as_str() < "12:00")
        })
    {
        return Err(
            "require one local morning time and at most one evening time"
                .into(),
        );
    }
    Ok(times)
}

fn put_routine(tx: &AppTx<'_>, routine: &Routine) -> Result<(), String> {
    tx.put(
        CONFIG,
        &serde_json::to_string(routine).map_err(|_| "invalid brief routine")?,
    )
}

// IPC edits one occurrence, not the whole routine. Apply membership changes
// inside the same transaction. A cancelled id must never be reused.
pub(super) fn check_slot_edit(
    tx: &AppTx<'_>,
    saved: &Schedule,
) -> Result<(), String> {
    let Some(mut routine) = read(tx)?.routine else {
        return Ok(());
    };
    let Some(i) = routine.ids.iter().position(|id| *id == saved.plan.id) else {
        return Ok(());
    };
    if saved.plan.mode == Mode::Cancelled {
        if i == 0 && routine.count == 2 {
            return Err("retired schedule".into());
        }
        routine.count = routine.count.min(i);
        return put_routine(tx, &routine);
    }
    if i >= routine.count || (i == 0) != (saved.plan.time.as_str() < "12:00") {
        return Err("retired schedule".into());
    }
    Ok(())
}

fn enable_application(
    tx: &AppTx<'_>,
    routine: &Routine,
    revision: u64,
) -> Result<(), String> {
    let mut cursor = None;
    loop {
        let rows = tx.list("plan/", cursor.as_deref(), PAGE_SIZE)?;
        if rows.is_empty() {
            break;
        }
        cursor = rows.last().map(|(k, _)| k.clone());
        for row in rows {
            let other = read_row(row)?;
            if other.plan.purpose == Purpose::DailyBrief
                && other.plan.mode == Mode::Active
                && !routine.ids.contains(&other.plan.id)
            {
                return Err("enable the application separately before changing this routine".into());
            }
        }
    }
    let next = revision
        .checked_add(1)
        .ok_or("settings version exhausted")?;
    tx.put("brief/enabled", "1")?;
    tx.put("brief/revision", &next.to_string())
}

impl Snapshot {
    fn desired(
        &self,
        enabled: Option<bool>,
        times: Option<Vec<String>>,
    ) -> Result<Option<(Routine, bool, Vec<String>)>, String> {
        let mut routine = self.routine.clone().unwrap_or_else(|| Routine {
            ids: [
                uuid::Uuid::now_v7().to_string(),
                uuid::Uuid::now_v7().to_string(),
            ],
            count: 0,
        });
        let current = &self.saved[..routine.count];
        if current.is_empty() && enabled != Some(true) {
            if times.is_some() {
                return Err("enable briefs before setting times".into());
            }
            return Ok(None);
        }
        let active = enabled.unwrap_or_else(|| {
            current.iter().all(|s| s.plan.mode == Mode::Active)
        });
        if enabled.is_none()
            && current
                .iter()
                .any(|s| (s.plan.mode == Mode::Active) != active)
        {
            return Err("specify whether to enable both occurrences".into());
        }
        if active && !self.settings.0 && enabled != Some(true) {
            return Err("application disabled".into());
        }
        let selected = canonical(times.unwrap_or_else(|| {
            if current.is_empty() {
                vec!["09:00".into(), "18:00".into()]
            } else {
                current.iter().map(|s| s.plan.time.clone()).collect()
            }
        }))?;
        routine.count = selected.len();
        Ok(Some((routine, active, selected)))
    }
}

pub(crate) fn configure(
    h: &Harness,
    expected: &Snapshot,
    input: &str,
    local: &str,
    enabled: Option<bool>,
    times: Option<Vec<String>>,
    revoked: impl Fn() -> bool,
) -> Result<Value, String> {
    let times = times.map(canonical).transpose()?;
    if enabled.is_none() && times.is_none() {
        return Err("missing schedule change".into());
    }
    let tz = TimeZone::get(local).map_err(|_| "local time unavailable")?;

    let desired = expected.desired(enabled, times)?;
    h.publish_notices(SPACE,"once",|tx,notices|{
        if revoked(){return Err("login expired".into())}
        let receipt=format!("brief/changed/{input}");
        if tx.get(&receipt)?.is_some() || &read(tx)?!=expected{
            return Err("schedule already changed".into())
        }
        let Some((mut routine,active,times))=desired else{
            return Ok(json!({"applied":true,"enabled":false,"times":[]}));
        };
        let now=Timestamp::now();
        let today=tz.to_datetime(now).date();
        // Reuse watermarks for paused slots. A cancelled slot can only be
        // replaced by an explicitly requested occurrence with a new id.
        for (i,id) in routine.ids.iter_mut().enumerate(){
            let mut old=expected.saved.get(i);
            if old.is_some_and(|s|s.plan.mode==Mode::Cancelled){
                if i>=times.len(){continue;}
                *id=uuid::Uuid::now_v7().to_string();
                old=None;
            }
            if old.is_none() && i>=times.len(){continue;}
            let mut plan=old.map(|s|s.plan.clone()).unwrap_or_else(||Plan{
                id:id.clone(),purpose:Purpose::DailyBrief,mode:Mode::Paused,
                start_date:today.to_string(),time:String::new(),
                time_zone:local.into(),grace_seconds:300,notify:false,
            });
            plan.mode=if active && i<times.len(){Mode::Active}else{Mode::Paused};
            if let Some(time)=times.get(i){
                plan.time=time.clone();
                plan.time_zone=local.into();
            }
            if old.is_some_and(|s|s.plan==plan){continue;}
            if plan.mode==Mode::Active {
                let (_,time,_)=plan.parse()?;
                let at=tz.to_timestamp(today.to_datetime(time)).map_err(|_|"invalid local time")?;
                let start=if at>now {today}else{today.tomorrow().map_err(|_|"date out of range")?};
                plan.start_date=start.to_string();
            }
            save_in(tx,notices,plan,old.map_or(0,|s|s.revision))?;
        }
        put_routine(tx,&routine)?;
        if active && !expected.settings.0{
            enable_application(tx,&routine,expected.settings.1)?;
        }
        tx.put(&receipt,"1")?;
        if revoked(){return Err("login expired".into())}
        Ok(json!({"applied":true,"enabled":active,"times":times,"time_zone":local}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn edit_evening(cancel: bool) {
        let root = tempfile::tempdir().unwrap();
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(root.path(), "local", model, stream).unwrap();
        let change = |id: &str, on, times| {
            configure(&h, &snapshot(&h).unwrap(), id, "UTC", on, times, || {
                false
            })
        };
        change("enable", Some(true), None).unwrap();
        if cancel {
            let slot = snapshot(&h).unwrap().saved.remove(1);
            let mut edit = slot.plan.clone();
            edit.mode = Mode::Cancelled;
            save(&h, edit, slot.revision).unwrap();
            change("pause", Some(false), None).unwrap();
            let rows = page(&h, None).unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|row| row.plan.mode != Mode::Active));
            assert_eq!(
                load(&h, &slot.plan.id).unwrap().plan.mode,
                Mode::Cancelled
            );
            let on = change("back", Some(true), None).unwrap();
            assert_eq!(on["times"], json!(["09:00"]));
        } else {
            change("remove", None, Some(vec!["08:00".into()])).unwrap();
            let slot = snapshot(&h).unwrap().saved.remove(1);
            let mut edit = slot.plan.clone();
            edit.mode = Mode::Active;
            assert!(
                save(&h, edit, slot.revision).is_err(),
                "removed occurrence became active"
            );
            assert_eq!(load(&h, &slot.plan.id).unwrap(), slot);
        }
    }
    #[tokio::test]
    async fn cancelled_evening_does_not_block_pause() {
        edit_evening(true).await
    }
    #[tokio::test]
    async fn removed_evening_cannot_be_reactivated_by_a_slot_edit() {
        edit_evening(false).await
    }
    #[tokio::test]
    async fn brief_configuration_cannot_reactivate_unrelated_plans() {
        let root = tempfile::tempdir().unwrap();
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(root.path(), "local", model, stream).unwrap();
        crate::due::set_enabled(&h, false).unwrap();
        save(
            &h,
            Plan {
                id: "unrelated".into(),
                purpose: Purpose::DailyBrief,
                mode: Mode::Active,
                start_date: "2030-01-01".into(),
                time: "11:00".into(),
                time_zone: "UTC".into(),
                grace_seconds: 300,
                notify: false,
            },
            0,
        )
        .unwrap();
        let before = snapshot(&h).unwrap();
        assert!(
            configure(&h, &before, "new", "UTC", Some(true), None, || false)
                .is_err()
        );
        assert_eq!(snapshot(&h).unwrap(), before);
        assert_eq!(page(&h, None).unwrap().len(), 1);
    }
    #[tokio::test]
    async fn unified_slots_preserve_ids_reject_stale_updates_and_roll_back_revocation()
     {
        let root = tempfile::tempdir().unwrap();
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(root.path(), "local", model, stream).unwrap();
        let run = |snapshot: &Snapshot, id: &str, on, times| {
            configure(&h, snapshot, id, "Asia/Shanghai", on, times, || false)
        };
        let start = snapshot(&h).unwrap();
        assert!(
            run(&start, "absent", None, Some(vec!["08:00".into()])).is_err()
        );
        assert_eq!(
            run(&start, "off", Some(false), None).unwrap()["times"],
            json!([])
        );
        assert!(page(&h, None).unwrap().is_empty());
        for bad in [
            vec![],
            vec!["21:00"],
            vec!["9:00"],
            vec!["08:01", "09:10"],
            vec!["01:13", "24:60"],
        ] {
            assert!(
                run(
                    &start,
                    "bad",
                    Some(true),
                    Some(bad.into_iter().map(str::to_string).collect())
                )
                .is_err()
            );
        }
        assert_eq!(
            run(&start, "on", Some(true), None).unwrap()["times"],
            json!(["09:00", "18:00"])
        );
        let active = snapshot(&h).unwrap();
        for row in &active.saved {
            assert!(matches!(
                row.when(Timestamp::now()).unwrap(),
                When::Next(_)
            ));
        }
        assert!(run(&start, "late", Some(false), None).is_err());
        assert!(run(&active, "on", Some(false), None).is_err());
        let change = std::cell::Cell::new(false);
        assert!(
            configure(
                &h,
                &active,
                "expire",
                "Asia/Shanghai",
                Some(false),
                None,
                || change.replace(true)
            )
            .is_err()
        );
        assert_eq!(snapshot(&h).unwrap(), active);
        run(&active, "pause", Some(false), None).unwrap();
        let paused = snapshot(&h).unwrap();
        assert!(paused.saved.iter().all(|s| s.plan.mode == Mode::Paused));
        assert_eq!(
            run(&paused, "time", None, Some(vec!["10:00".into()])).unwrap()["enabled"],
            false
        );
        let single = snapshot(&h).unwrap();
        assert_eq!(
            run(&single, "resume", Some(true), None).unwrap()["times"],
            json!(["10:00"])
        );
        let resumed = snapshot(&h).unwrap();
        assert_eq!(resumed.saved[0].plan.mode, Mode::Active);
        assert_eq!(resumed.saved[1].plan.mode, Mode::Paused);
        assert_eq!(resumed.routine.unwrap().ids, active.routine.unwrap().ids);
    }
}
