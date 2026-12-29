import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { v7 } from "uuid";
import { createBriefApi, Rejected, type BriefPort, type BriefResult, type Settings } from "./morning-brief-api";
import { Publication, type OpenSource } from "./History";
import { SchedulePanel } from "./SchedulePanel";
import "./morning-brief.css";

export type MorningBriefProps = {
  port: BriefPort;
  epoch: string;
  openSource: OpenSource;
  onSessionInvalid?: () => void;
};
type Api = ReturnType<typeof createBriefApi>;
type History = Awaited<ReturnType<Api["history"]>>;

// One unresolved operation key per live bridge. Never cache a session or its content.
const unresolved = new WeakMap<BriefPort, { epoch: string; inputId: string }>();

export function MorningBriefApp(props: MorningBriefProps) {
  return <Workspace key={props.epoch} {...props} />;
}

function Workspace({ port, epoch, openSource, onSessionInvalid }: MorningBriefProps) {
  const api = useMemo(() => createBriefApi(port, epoch), [port, epoch]);
  const [settings, setSettings] = useState<Settings>();
  const [history, setHistory] = useState<History>();
  const [waiting, setWaiting] = useState(() => {
    const prior = unresolved.get(port);
    return prior?.epoch === epoch ? prior.inputId : undefined;
  });
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [invalid, setInvalid] = useState(false);
  const [retry, setRetry] = useState(0);
  const [refresh, setRefresh] = useState(0);
  const newest = useRef(0);
  const writing = useRef(false);
  const active = useRef(true);
  const sessionInvalid = useRef(onSessionInvalid);
  sessionInvalid.current = onSessionInvalid;

  useEffect(() => {
    active.current = true;
    return () => { active.current = false; newest.current++; };
  }, []);

  const failed = useCallback((error: unknown, text: string) => {
    if (!active.current) return;
    if (error instanceof Rejected && error.failure.scope === "session") {
      setInvalid(true);
      setHistory(undefined);
      sessionInvalid.current?.();
    } else {
      setError(text);
    }
  }, []);

  useEffect(() => {
    const order = ++newest.current;
    setLoading(true);
    setError("");
    setConfirm(false);
    void (async () => {
      try {
        const prefs = await api.settings();
        if (order !== newest.current) return;
        setSettings(prefs);
        if (!prefs.enabled) {
          setHistory(undefined);
          return;
        }
        const page = await api.history(null);
        if (order === newest.current) setHistory(page);
      } catch (error) {
        if (order === newest.current) {
          setHistory(undefined);
          setSettings(undefined);
          failed(error, "暂时无法读取晨报，请刷新后再试。");
        }
      } finally {
        if (order === newest.current) setLoading(false);
      }
    })();
  }, [api, refresh, failed]);

  const forget = useCallback((inputId: string) => {
    if (unresolved.get(port)?.inputId === inputId) unresolved.delete(port);
    setWaiting(undefined);
  }, [port]);

  const settle = useCallback((result: BriefResult) => {
    if (!active.current || unresolved.get(port)?.inputId !== result.inputId) return;
    if (result.state === "pending") {
      setWaiting(result.inputId);
      setMessage("已收到请求，正在核实生成结果。");
      return;
    }
    forget(result.inputId);
    setError("");
    setMessage({
      published: "晨报已发布到主聊。",
      failed: "本次生成失败，没有发布晨报。",
      noNewSources: "现在没有需要你回应的事项，未调用模型。",
      sourcesChanged: "整理期间事项已变化，本次没有发布。",
    }[result.state]);
    if (result.state === "published") setRefresh(n => n + 1);
  }, [forget, port]);

  useEffect(() => {
    if (!waiting || !settings?.enabled || invalid) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const delays = [250, 750, 1500, 3000, 6000, 10000];
    async function poll(id: string, index: number) {
      try {
        const result = await api.lookup(id);
        if (!live) return;
        if (result.state !== "pending") return settle(result);
        if (index + 1 < delays.length) {
          timer = setTimeout(() => void poll(id, index + 1), delays[index + 1]);
        } else {
          setMessage("尚未核实结果，可稍后按原编号再查。");
        }
      } catch (error) {
        if (live) failed(error, "结果尚未核实，请按原编号查询。");
      }
    }
    timer = setTimeout(() => void poll(waiting, 0), delays[0]);
    return () => { live = false; clearTimeout(timer); };
  }, [api, waiting, retry, settings, invalid, settle, failed]);

  async function generate() {
    if (!settings?.enabled || writing.current || waiting || !confirm) return;
    writing.current = true;
    setBusy(true);
    setConfirm(false);
    setError("");
    setMessage("正在核对待回应的事项…");
    const inputId = v7();
    unresolved.set(port, { epoch, inputId });
    try {
      settle(await api.generate(inputId, settings.revision));
    } catch (error) {
      if (!active.current) return;
      if (error instanceof Rejected && ["STALE_REVISION", "INVALID_INPUT", "FORBIDDEN"].includes(error.failure.code)) {
        forget(inputId);
        setMessage("当前设置不允许生成，已重新读取设置。");
        setRefresh(n => n + 1);
      } else {
        setMessage("生成结果待核实，没有重新提交。");
        setWaiting(inputId);
        failed(error, "暂未收到确认，将按原编号查询。");
      }
    } finally {
      writing.current = false;
      if (active.current) setBusy(false);
    }
  }

  async function configure() {
    if (!settings || writing.current) return;
    writing.current = true;
    setBusy(true);
    setMessage("");
    try {
      const saved = await api.configure(!settings.enabled, settings.revision);
      if (active.current) {
        setSettings(saved);
        if (!saved.enabled) setHistory(undefined);
      }
    } catch (error) {
      failed(error, "更改未确认，请核对当前开关。");
      if (active.current) setMessage("更改未确认，请核对当前开关。");
    } finally {
      writing.current = false;
      if (active.current) {
        setBusy(false);
        setRefresh(n => n + 1);
      }
    }
  }

  async function more() {
    if (!history?.nextCursor || loading) return;
    const order = ++newest.current;
    setLoading(true);
    setError("");
    try {
      const page = await api.history(history.nextCursor);
      if (order === newest.current) setHistory({
        items: [...history.items, ...page.items], nextCursor: page.nextCursor,
      });
    } catch (error) {
      if (order === newest.current) failed(error, "未能读取更早的记录，请刷新后再试。");
    } finally {
      if (order === newest.current) setLoading(false);
    }
  }

  if (invalid) return <section className="mb-app" role="alert">请重新确认登录后查看晨报。</section>;
  const today = new Intl.DateTimeFormat("zh-CN", { month: "long", day: "numeric", weekday: "long" }).format(new Date());
  return (
    <section className="mb-app" aria-label="晨报">
      <header className="mb-head">
        <div className="mb-title">
          <svg width="34" height="34" viewBox="0 0 34 34" aria-hidden="true">
            <path d="M3 23h28M8 28h18M9 23a8 8 0 0 1 16 0M17 4v5M5 10l4 4m20-4-4 4M3 18h2m24 0h2"/>
          </svg>
          <h1>晨报</h1>
        </div>
        <button type="button" className="mb-quiet" disabled={loading || busy}
          onClick={() => setRefresh(n => n + 1)}>刷新</button>
      </header>
      <div className="mb-overview" aria-busy={loading}>
        <p className="mb-date">{today}</p>
        {settings?.enabled && <>
          <p>汇总等你回复的问题，生成后发到主聊。</p>
          {confirm ? <div className="mb-confirm">
            <p>生成会使用当前账号的额度。没有待回应的事项时，不调用模型。</p>
            <div className="mb-row">
              <button type="button" className="mb-primary" onClick={() => void generate()}>确认生成</button>
              <button type="button" onClick={() => setConfirm(false)}>取消</button>
            </div>
          </div> : waiting ? <div className="mb-row">
            <button type="button" onClick={() => { setError(""); setRetry(n => n + 1); }}>核实结果</button>
            <button type="button" className="mb-quiet" onClick={() => {
              forget(waiting); setMessage("已停止等待。原请求仍可能完成。"); setError("");
            }}>停止等待</button>
          </div> :
            <button type="button" className="mb-primary" disabled={busy || loading}
              onClick={() => setConfirm(true)}>生成晨报</button>}
        </>}
        {settings && !settings.enabled && <p>晨报已停用。重新启用后可查看原有记录。</p>}
        {loading && !history && <div className="mb-placeholder" aria-label="读取中" />}
        <p role="status">{message}</p>
        {error && <p role="alert">{error}</p>}
      </div>
      {settings?.enabled && history && <section aria-label="晨报历史" className="mb-history">
        <h2>历史记录</h2>
        {history.items.length === 0 && <p className="mb-empty">还没有晨报。生成后，你可以在这里回看并打开原任务。</p>}
        {history.items.map((brief, index) =>
          <Publication key={brief.messageId + "/" + settings.revision} brief={brief}
            latest={!index} openSource={openSource} lookupUsage={api.usage} onError={failed} />
        )}
        {history.nextCursor && <button type="button" disabled={loading} onClick={() => void more()}>查看更早记录</button>}
      </section>}
      {settings && <SchedulePanel api={api} settings={settings} refresh={refresh} busy={busy}
        onToggle={() => void configure()} onError={failed} />}
    </section>
  );
}
