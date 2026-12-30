import { useEffect, useRef, useState, type FormEvent } from "react";
import { v7 } from "uuid";
import { createBriefApi, Rejected, type Plan, type Schedule, type Settings } from "./morning-brief-api";

type Api = ReturnType<typeof createBriefApi>;
type Page = Awaited<ReturnType<Api["schedules"]>>;
type Edit = { plan: Plan; revision: string };

function initial(daily: boolean): Edit {
  const day = new Date();
  day.setDate(day.getDate() + 1);
  const padded = (value: number) => String(value).padStart(2, "0");
  return {
    revision: "0",
    plan: {
      planId: v7(), mode: "active", notify: false, graceSeconds: "300",
      startDate: [day.getFullYear(), padded(day.getMonth() + 1), padded(day.getDate())].join("-"),
      timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone, time: "09:00",
      ...(daily ? { kind: "dailyBrief", text: null } as const : { kind: "once", text: "" } as const),
    },
  };
}

function outcome(saved: Schedule) {
  const result = saved.lastEffect;
  if (!result) return "";
  if (result.state !== "delivered") return {
    failed: "生成失败", missed: "已错过", noNewSources: "没有新事项", sourcesChanged: "事项已变化，未发布",
  }[result.state];
  return "已发到主聊" + {
    off: "", skipped: "，跳过系统通知", accepted: "，系统已受理通知",
    unknown: "，通知未确认", failed: "，系统通知失败",
  }[result.notification];
}

function nextTime(saved: Schedule) {
  if (saved.plan.mode === "cancelled") return "已取消";
  if (saved.plan.mode === "paused") return "已暂停";
  if (saved.phase === "missed") return "已过补发时间";
  if (saved.phase === "due") return "已到时间";
  if (!saved.nextAt) return "本期已结束";
  try {
    return "下次 " + new Intl.DateTimeFormat("zh-CN", {
      timeZone: saved.plan.timeZone, dateStyle: "medium", timeStyle: "short",
    }).format(new Date(saved.nextAt));
  } catch {
    return saved.nextAt;
  }
}

function Editor({ edit, close, save, busy }: {
  edit: Edit; close: () => void; save: (value: Edit) => void; busy: boolean;
}) {
  const plan = edit.plan;
  const daily = plan.kind === "dailyBrief";
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const get = (key: string) => String(data.get(key) ?? "").trim();
    const fields = {
      startDate: get("startDate"), time: get("time"), timeZone: get("timeZone"),
      notify: data.has("notify"), graceSeconds: get("graceSeconds"),
    };
    save({ revision: edit.revision, plan: daily ? { ...plan, ...fields } : { ...plan, ...fields, text: get("text") } });
  };
  return <form className="mb-form" onSubmit={submit}>
    <h3>{daily ? "每日晨报" : "一次性提醒"}</h3>
    {daily ? <p>有新事项时使用到点时登录账号的额度。退出应用后不保证准时送达。</p>
      : <label>提醒内容<input name="text" required defaultValue={plan.text} placeholder="例如，确认回访时间" /></label>}
    <div className="mb-fields">
      <label>{daily ? "开始日期" : "日期"}<input required name="startDate" type="date" defaultValue={plan.startDate} /></label>
      <label>当地时间<input required name="time" type="time" defaultValue={plan.time} /></label>
      <label>计划时区<input required name="timeZone" defaultValue={plan.timeZone} /></label>
      <label>允许延迟的秒数<input required name="graceSeconds" type="number" min="0" max="86400" defaultValue={plan.graceSeconds} /></label>
    </div>
    <label className="mb-check"><input type="checkbox" name="notify" defaultChecked={plan.notify} />同时发送系统通知</label>
    <div className="mb-row">
      <button type="submit" className="mb-primary" disabled={busy}>保存计划</button>
      <button type="button" disabled={busy} onClick={close}>放弃修改</button>
    </div>
  </form>;
}

export function SchedulePanel({ api, refresh, settings, busy, onToggle, onError }: {
  api: Api; settings: Settings; refresh: number; busy: boolean; onToggle: () => void;
  onError: (error: unknown, text: string) => void;
}) {
  const [page, setPage] = useState<Page>();
  const [editing, edit] = useState<Edit>();
  const [cancelling, cancel] = useState<Edit>();
  const [message, setMessage] = useState("");
  const [saving, setSaving] = useState(false);
  const [reload, setReload] = useState(0);
  const [open, setOpen] = useState(false);
  const blocked = busy || saving;
  const version = useRef(0);
  const sending = useRef(false);

  useEffect(() => {
    if (!open) return;
    const seq = ++version.current;
    void api.schedules(null, null)
      .then(value => { if (seq === version.current) setPage(value); })
      .catch(error => {
        if (seq === version.current) {
          setPage(undefined);
          onError(error, "无法读取计划，请刷新。");
        }
      });
    return () => { version.current++; };
  }, [api, refresh, reload, open, onError]);

  async function more() {
    if (!page?.nextCursor) return;
    const seq = ++version.current;
    try {
      const next = await api.schedules(null, page.nextCursor);
      if (version.current === seq) setPage({ items: [...page.items, ...next.items], nextCursor: next.nextCursor });
    } catch (error) {
      if (version.current === seq) onError(error, "无法读取后续计划，请刷新。");
    }
  }

  async function save({ plan, revision }: Edit) {
    if (blocked || sending.current) return;
    sending.current = true;
    cancel(undefined);
    setSaving(true);
    setMessage("");
    try {
      await api.save(plan, revision);
      setMessage(plan.mode === "cancelled" ? "计划已取消。" : "计划已保存。");
      edit(undefined);
    } catch (error) {
      if (error instanceof Rejected && error.failure.code === "INVALID_INPUT") {
        setMessage("请核对日期、时间、时区和提醒内容。");
        return;
      }
      try {
        const current = (await api.schedules(plan.planId, null)).items[0];
        if (current && BigInt(current.revision) === BigInt(revision) + 1n
            && Object.keys(plan).every(key => current.plan[key as keyof Plan] === plan[key as keyof Plan])) {
          edit(undefined);
          setMessage("已查到这次修改。");
        } else {
          setMessage("计划未确认，请与当前记录核对。");
        }
      } catch (lookupError) {
        onError(lookupError, "尚未核实计划，未重新提交。");
      }
    } finally {
      sending.current = false;
      setSaving(false);
      setReload(n => n + 1);
    }
  }

  return <details className="mb-options" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>提醒与设置</summary>
    <div className="mb-row mb-between">
      <span>晨报{settings.enabled ? "已启用" : "已停用"}</span>
      <button type="button" disabled={blocked || !!editing || !!cancelling} onClick={onToggle}>
        {settings.enabled ? "停用晨报" : "启用晨报"}
      </button>
    </div>
    <p className="mb-muted">停用会保留历史和计划。一次性提醒不使用模型。</p>
    <div className="mb-row">
      <button type="button" disabled={blocked || !!editing || !!cancelling} onClick={() => edit(initial(false))}>添加提醒</button>
      <button type="button" disabled={blocked || !!editing || !!cancelling || !settings.enabled}
        onClick={() => edit(initial(true))}>设置每日晨报</button>
    </div>
    {editing && <Editor key={editing.plan.planId} edit={editing} close={() => edit(undefined)}
      save={value => void save(value)} busy={blocked || (editing.plan.kind === "dailyBrief" && !settings.enabled)} />}
    {cancelling && <section className="mb-confirm">
      <p>取消“{cancelling.plan.kind === "dailyBrief" ? "每日晨报" : cancelling.plan.text}”后，将不再按原计划提醒。</p>
      <div className="mb-row">
        <button type="button" disabled={blocked} onClick={() => cancel(undefined)}>保留计划</button>
        <button type="button" disabled={blocked} onClick={() => void save(cancelling)}>确认取消</button>
      </div>
    </section>}
    <p role="status">{message}</p>
    {page?.items.map(item => {
      const { plan } = item;
      const mutable = !blocked && !editing && !cancelling && (plan.kind === "dailyBrief" || !item.lastEffect);
      const paused = plan.mode === "paused";
      const change = (mode: Plan["mode"]) => void save({ ...item, plan: { ...plan, mode } });
      return <section className="mb-plan" key={plan.planId}>
        <h3>{plan.kind === "dailyBrief" ? "每日晨报" : plan.text}</h3>
        <p>{nextTime(item)} · {plan.timeZone} · {plan.notify ? "系统通知已开启" : "仅主聊"}</p>
        {item.lastEffect && <p className="mb-muted">{item.lastPeriod} · {outcome(item)}</p>}
        {plan.mode !== "cancelled" && mutable && <div className="mb-row">
          <button type="button" onClick={() => edit(item)}>修改</button>
          <button type="button" onClick={() => change(paused ? "active" : "paused")}>{paused ? "恢复" : "暂停"}</button>
          <button type="button" className="mb-quiet"
            onClick={() => cancel({ revision: item.revision, plan: { ...plan, mode: "cancelled" } })}>取消计划</button>
        </div>}
      </section>;
    })}
    {page?.nextCursor && <button type="button" disabled={blocked} onClick={() => void more()}>更多计划</button>}
  </details>;
}
