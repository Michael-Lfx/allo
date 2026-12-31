import { useState, useEffect, useId, useMemo, useRef } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Alert, AlertDescription, AlertTitle } from "@flowy/design-system";
import { Badge } from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import { Calendar } from "@flowy/design-system";
import { Card, CardContent, CardHeader } from "@flowy/design-system";
import {
  Dialog,
  DialogBody,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@flowy/design-system";
import { Field, FieldError, FieldGroupLabel, FieldLabel } from "@flowy/design-system";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@flowy/design-system";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Input } from "@flowy/design-system";
import { Popover, PopoverContent, PopoverTrigger } from "@flowy/design-system";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@flowy/design-system";
import { InlineSkeleton } from "../components/inline-skeleton";
import { Skeleton } from "@flowy/design-system";
import { Switch } from "@flowy/design-system";
import { Textarea } from "@flowy/design-system";
import { Tile } from "@flowy/design-system";
import {
  AlignLeft,
  CalendarIcon,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronsUpDown,
  Clock,
  Filter,
  ListIcon,
  MoreHorizontal,
  Play,
  Plus,
  Radio,
  Search,
  Square,
  X,
} from "@flowy/design-system";
import { Spinner } from "@flowy/design-system";
import { SegmentedControl } from "@flowy/design-system";
import { cn } from "@flowy/design-system";

import { artifactLocalName } from "../chat/composer/artifact-name";
import { PageShell, PageBody, PageHeader } from "../shell/PageShell";
import { useBackendStubs, type RoutineSummary } from "../backend-stubs";
import { buildArgsTemplate, describeArgType, type ActionInputSchema } from "./action-args";
import { formatTaskTime } from "../tasks/tasks";
import i18n from "i18next";

type ScheduleTrigger = {type: "schedule"; label: string; recurring: boolean};
type ManualTrigger = {type: "manual"; label: string};
type EventBusTrigger = {type: "event-bus"; label: string};
type Trigger = ScheduleTrigger | ManualTrigger | EventBusTrigger;
export interface Routine extends RoutineSummary {
  id: string;
  name: string;
  actionName?: string;
  trigger: Trigger;
  lastFiredAt?: string;
  lastRun?: {status: "running" | "error" | "success" | "pending_approval"};
  managedBy?: string;
}

interface ActionCatalogEntry {
  name: string;
  description: string;
  inputSchema?: ActionInputSchema;
  ownerType: string;
  ownerId: string;
  requiresApproval: boolean;
}

export function projectRoutine(row: RoutineSummary): Routine {
  const status = row.lastRunStatus;
  return {
    ...row,
    name: row.title,
    id: row.routineId,
    trigger: {type: "schedule", label: row.scheduleLabel, recurring: row.kind === "recurring"},
    lastRun: status === "idle" ? undefined : {
      status: status === "failed" ? "error" : status === "succeeded" ? "success" : status,
    },
  };
}

export function useRoutines() {
  const backend = useBackendStubs();
  const [attempt, retry] = useState(0);
  const [result, setResult] = useState<{source: typeof backend; attempt: number; rows: Routine[] | null}>();
  useEffect(() => {
    let active = true;
    function finish(rows: Routine[] | null) {
      if (active) setResult({source: backend, attempt, rows});
    }
    void backend.listRoutines().then(response => {
      finish(response.ok ? response.data.map(projectRoutine) : null);
    }).catch(() => finish(null));
    return () => { active = false; };
  }, [backend, attempt]);
  const rows = result?.source === backend && result.attempt === attempt ? result.rows : undefined;
  return {routines: rows, isLoading: rows === undefined, error: rows === null, refetch: () => retry(n => n + 1)};
}

export const routineDisplayName = (r: Routine) => r.name || r.scheduleLabel;
export const hasOwnName = (r: Routine) => !!r.name.trim();
export const lastRunFailed = (r: Routine) => r.lastRun?.status === "error";
export const describeTrigger = (trigger: Trigger) => trigger.label;
export const describeOutcome = (r: Routine) => r.cronExpression ?? r.actionName ?? "";
const actionLabel = (r: Routine) => r.actionName ?? r.scheduleLabel;
export function relativeTime(date: string) {
  const value = Date.parse(date);
  return Number.isFinite(value) ? formatTaskTime(value, Date.now(), i18n.language) : "—";
}

function format(date: Date, pattern: "PPP" | "HH:mm" | "yyyy-MM-dd") {
  const two = (n: number) => String(n).padStart(2, "0");
  if (pattern === "PPP") return new Intl.DateTimeFormat(i18n.language, {dateStyle:"long"}).format(date);
  if (pattern === "HH:mm") return two(date.getHours()) + ":" + two(date.getMinutes());
  return [date.getFullYear(), two(date.getMonth()+1), two(date.getDate())].join("-");
}

type TriggerType = Trigger["type"];

type ViewMode = "timeline" | "calendar" | "table";
// One pick at a time, from two groups in the menu: by state (all, failing) or by
// trigger. Paused routines are not a pick: the menu's "Show paused" switch adds
// them to whichever one is picked.
type TableFilter = "all" | "failing" | "schedule" | "event-bus" | "manual";

// A routine is "failing" when its most recent run errored.
function isFailing(r: Routine): boolean {
  return r.lastRun?.status === "error";
}

function formatDateTime(t: TFunction, dateStr: string | null): string {
  const missing = t("datetime.missing");
  if (!dateStr) return missing;
  const d = new Date(dateStr);
  if (isNaN(d.getTime())) return missing;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function isPast(dateStr: string | null): boolean {
  if (!dateStr) return false;
  return new Date(dateStr).getTime() < Date.now();
}

function isSchedule(r: Routine): r is Routine & { trigger: ScheduleTrigger } {
  return r.trigger.type === "schedule";
}

function isEventBus(r: Routine): r is Routine & { trigger: EventBusTrigger } {
  return r.trigger.type === "event-bus";
}

function isManual(r: Routine): r is Routine & { trigger: ManualTrigger } {
  return r.trigger.type === "manual";
}

// A one-off task is done once its schedule consumed it: the trigger fired
// (lastFiredAt is only ever set by a real trigger fire, never by "Run now") and
// the run reached a terminal state — a still-running or approval-pending run
// keeps the card in the live section. Recurring schedules never complete.
function isCompletedOneOff(r: Routine): boolean {
  if (!isSchedule(r) || r.trigger.recurring) return false;
  if (!r.lastFiredAt) return false;
  const status = r.lastRun?.status;
  return status !== "running" && status !== "pending_approval";
}

// A paused routine is one switched off that is not Done. A run still going on
// (running or waiting for approval) keeps it in view, as it keeps a fired
// one-off out of Done.
function isPaused(r: Routine): boolean {
  if (r.enabled || isCompletedOneOff(r)) return false;
  const status = r.lastRun?.status;
  return status !== "running" && status !== "pending_approval";
}

// The routines the list's filter and search keep, before paused ones are hidden.
function filterRoutines(routines: Routine[], filter: TableFilter, search: string): Routine[] {
  let list = routines;
  if (filter !== "all") {
    list = list.filter((r) => {
      if (filter === "failing") return isFailing(r);
      if (filter === "schedule") return isSchedule(r);
      if (filter === "event-bus") return isEventBus(r);
      if (filter === "manual") return isManual(r);
      return true;
    });
  }
  const q = search.trim().toLowerCase();
  if (q) {
    list = list.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.actionName?.toLowerCase().includes(q) ||
        actionLabel(r).toLowerCase().includes(q) ||
        r.trigger.type.includes(q),
    );
  }
  return list;
}

function scheduleSubtypeLabel(t: TFunction, trigger: ScheduleTrigger): string {
  return trigger.recurring ? t("schedule.subtypeRecurring") : t("schedule.subtypeOneOff");
}
// Adapts shadcn's Popover + Calendar recipe to our string-shaped form state.
// The form stores `YYYY-MM-DD` (Zod string + RRULE expect it); Calendar speaks
// Date. Parse/format here so the rest of the form stays unchanged. We avoid
// `new Date("YYYY-MM-DD")` (which parses as UTC midnight and can shift the day
// in negative TZs) by constructing from local components.

function parseLocalDateString(value: string): Date | undefined {
  if (!value) return undefined;
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!m) return undefined;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return isNaN(d.getTime()) ? undefined : d;
}

function DatePickerInput({
  id,
  value,
  onChange,
  onBlur,
  invalid,
  placeholder,
}: {
  id: string;
  value: string;
  onChange: (next: string) => void;
  onBlur?: () => void;
  invalid?: boolean;
  placeholder: string;
}) {
  const [open, setOpen] = useState(false);
  const date = parseLocalDateString(value);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          id={id}
          onBlur={onBlur}
          aria-invalid={invalid || undefined}
          align="between"
          className="w-full"
        >
          <span className={date ? "" : "text-muted-foreground"}>
            {date ? format(date, "PPP") : placeholder}
          </span>
          <ChevronDown className="h-4 w-4 opacity-50" />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-auto overflow-hidden p-0" align="start" collisionPadding={4}>
        <Calendar
          mode="single"
          selected={date}
          captionLayout="dropdown"
          defaultMonth={date}
          onSelect={(d) => {
            onChange(d ? format(d, "yyyy-MM-dd") : "");
            setOpen(false);
          }}
        />
      </PopoverContent>
    </Popover>
  );
}

const TRIGGER_BADGE_VARIANT: Record<TriggerType, "brand" | "info" | "muted"> = {
  schedule: "brand",
  "event-bus": "info",
  manual: "muted",
};

function TriggerBadge({
  trigger,
  showSubtype = true,
}: {
  trigger: Trigger;
  showSubtype?: boolean;
}) {
  const { t } = useTranslation("routines");
  const icon =
    trigger.type === "schedule" ? (
      <Clock aria-hidden />
    ) : trigger.type === "manual" ? (
      <Play aria-hidden />
    ) : (
      <Radio aria-hidden />
    );
  return (
    <span className="inline-flex items-center gap-2">
      <Badge variant={TRIGGER_BADGE_VARIANT[trigger.type]}>
        {icon}
        {t(`trigger.${trigger.type}`)}
      </Badge>
      {showSubtype && trigger.type === "schedule" && (
        <span className="text-aux text-muted-foreground">· {scheduleSubtypeLabel(t, trigger)}</span>
      )}
    </span>
  );
}

function getDaysInMonth(year: number, month: number): number {
  return new Date(year, month + 1, 0).getDate();
}

function getFirstDayOfWeek(year: number, month: number): number {
  return new Date(year, month, 1).getDay();
}

function isSameDay(d1: Date, d2: Date): boolean {
  return (
    d1.getFullYear() === d2.getFullYear() &&
    d1.getMonth() === d2.getMonth() &&
    d1.getDate() === d2.getDate()
  );
}

// Re-render on a coarse minute-ish tick so relative times ("in 12 min") in the
// panel stay fresh without a per-second counter.
function useMinuteTick() {
  const [, tick] = useState(0);
  useEffect(() => {
    const id = setInterval(() => tick((n) => n + 1), 30_000);
    return () => clearInterval(id);
  }, []);
}

// A single vertical stat cell: a small muted label over a larger number.
function StatCell({
  label,
  value,
  valueClassName = "text-foreground",
}: {
  label: string;
  /** Null while the routines load. */
  value: number | null;
  valueClassName?: string;
}) {
  return (
    <div className="flex flex-col gap-1">
      <div className="text-aux text-muted-foreground">{label}</div>
      <div className={`text-title tabular-nums ${valueClassName}`}>
        {value ?? <InlineSkeleton className="h-4 w-6" />}
      </div>
    </div>
  );
}

// "Next up" — the soonest future run. The name uses the same display-name
// derivation as the list rows, and the ETA is formatted by date-fns ("in 31
// minutes" / "in 2 hours"), matching the relative time the rows show.
function NextUpBlock({ routine, loading }: { routine: Routine | undefined; loading: boolean }) {
  const { t } = useTranslation("routines");
  useMinuteTick();

  const target = routine?.nextRunAt ? new Date(routine.nextRunAt) : null;
  const hasNext = !!routine && !!target && !Number.isNaN(target.getTime());
  const overdue = hasNext && target!.getTime() <= Date.now();
  const rel = !hasNext
    ? null
    : overdue
      ? t("stats.etaOverdue")
      : relativeTime(target!.toISOString());

  return (
    <div className="flex min-w-0 flex-col justify-center gap-2 px-5 py-4 sm:px-6 sm:py-5">
      <div className="flex items-center gap-1 text-aux text-muted-foreground">
        <Clock className="size-3.5 flex-shrink-0" aria-hidden />
        {t("stats.nextUp")}
      </div>
      {loading ? (
        <div className="text-ui">
          <InlineSkeleton className="h-3.5 w-40" />
        </div>
      ) : hasNext ? (
        <div className="truncate text-ui text-foreground">
          {routineDisplayName(routine!)}
          <span className="text-muted-foreground"> — {rel}</span>
        </div>
      ) : (
        <div className="text-ui text-subtle-foreground">{t("stats.noUpcoming")}</div>
      )}
    </div>
  );
}

function StatsBar({ routines, loading }: { routines: Routine[]; loading: boolean }) {
  const { t } = useTranslation("routines");
  const active = routines.filter((r) => r.enabled).length;
  // The same paused routines the list hides and the menu counts.
  const paused = routines.filter(isPaused).length;
  const nextRoutine = routines
    .filter((r) => r.enabled && r.nextRunAt && !isPast(r.nextRunAt))
    .sort((a, b) => new Date(a.nextRunAt!).getTime() - new Date(b.nextRunAt!).getTime())[0];

  return (
    <div className="flex flex-col overflow-hidden rounded-12 border border-border bg-surface sm:flex-row sm:items-stretch">
      {/* Stat cells — generously spaced, each label-over-number. */}
      <div className="flex flex-wrap items-center gap-6 px-5 py-4 sm:flex-1 sm:flex-nowrap sm:gap-10 sm:px-6 sm:py-5">
        <StatCell label={t("stats.total")} value={loading ? null : routines.length} />
        <StatCell label={t("stats.active")} value={loading ? null : active} />
        <StatCell
          label={t("stats.paused")}
          value={loading ? null : paused}
          valueClassName="text-muted-foreground"
        />
      </div>

      {/* Thin divider, then the next-up block. */}
      <div className="h-px w-full bg-border sm:h-auto sm:w-px" />
      <NextUpBlock routine={nextRoutine} loading={loading} />
    </div>
  );
}

function TimelineView({
  routines,
  onToggle,
  onDelete,
}: {
  routines: Routine[];
  onToggle?: (id: string, enabled: boolean) => void;
  onDelete: (id: string) => void;
}) {
  const { t } = useTranslation("routines");
  const scheduleOnly = routines.filter(isSchedule);
  const sorted = [...scheduleOnly].sort((a, b) => {
    const aTime = a.nextRunAt ? new Date(a.nextRunAt).getTime() : Infinity;
    const bTime = b.nextRunAt ? new Date(b.nextRunAt).getTime() : Infinity;
    return aTime - bTime;
  });

  const now = Date.now();
  const nowIndex = sorted.findIndex((r) => r.nextRunAt && new Date(r.nextRunAt).getTime() > now);

  return (
    <div className="relative mx-auto max-w-2xl py-4">
      {/* Timeline rail: a 2px border on a zero-width element, not a sized
          box, so it authors no off-scale edge length. */}
      <div className="absolute bottom-0 left-3 top-0 border-l-2 border-border sm:left-6" />

      {sorted.map((routine, i) => {
        const past = isPast(routine.nextRunAt);
        const showNowLine = nowIndex === i;
        const trigger = routine.trigger as ScheduleTrigger;
        const recurring = !!trigger.recurring;

        return (
          <div key={routine.id}>
            {showNowLine && (
              <div className="relative mb-4 flex items-center py-2">
                <div className="absolute left-1 h-3 w-3 rounded-full border-2 border-destructive bg-destructive ring-2 ring-destructive-border z-10 sm:left-4" />
                <div className="ml-8 h-px flex-1 bg-destructive sm:ml-12" />
                <span className="ml-2 flex-shrink-0 text-aux text-destructive">{t("now")}</span>
              </div>
            )}
            <div className={`relative mb-3 flex items-start ${past ? "opacity-50" : ""}`}>
              <div
                className={`absolute left-[6px] top-4 h-3 w-3 rounded-full border-2 z-10 sm:left-[18px] ${
                  routine.enabled
                    ? recurring
                      ? "border-brand bg-brand"
                      : "border-info bg-info"
                    : "border-border-strong bg-border-strong"
                }`}
              />

              <div className="ml-8 flex-1 rounded-12 border border-border bg-surface p-3 shadow-1 sm:ml-12 sm:p-4">
                <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between sm:gap-3">
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="truncate text-section text-foreground">
                        {routineDisplayName(routine)}
                      </h3>
                      <TriggerBadge trigger={routine.trigger} />
                      {!routine.enabled && (
                        <Badge variant="muted">{t("routine.badgeDisabled")}</Badge>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-aux text-muted-foreground">
                      <span>
                        {routine.nextRunAt
                          ? formatDateTime(t, routine.nextRunAt)
                          : t("routine.noNextRun")}
                      </span>
                      <span className="hidden sm:inline">·</span>
                      <span>{actionLabel(routine)}</span>
                    </div>
                  </div>
                  <div className="flex flex-shrink-0 items-center gap-1 self-end sm:self-auto">
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled
                      className={
                        routine.enabled
                          ? "text-muted-foreground"
                          : "text-success-fg hover:bg-success-bg"
                      }
                    >
                      {routine.enabled ? t("routine.disable") : t("routine.enable")}
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"

                      disabled={true}
                      title={
                        routine.managedBy
                          ? t("managed.deleteDisabled", {
                              app: routine.managedBy,
                            })
                          : undefined
                      }
                      className="text-destructive hover:bg-destructive-bg"
                    >
                      {t("routine.delete")}
                    </Button>
                  </div>
                </div>
              </div>
            </div>
          </div>
        );
      })}

      {nowIndex === -1 && sorted.length > 0 && (
        <div className="relative flex items-center py-2">
          <div className="absolute left-4 h-3 w-3 rounded-full border-2 border-destructive bg-destructive ring-2 ring-destructive-border z-10" />
          <div className="ml-12 h-px flex-1 bg-destructive" />
          <span className="ml-2 flex-shrink-0 text-aux text-destructive">{t("now")}</span>
        </div>
      )}

      {sorted.length === 0 && routines.length === 0 && (
        <div className="py-12 text-center text-ui text-subtle-foreground">
          {t("routine.noRoutinesScheduled")}
        </div>
      )}
    </div>
  );
}

function CalendarView({ routines }: { routines: Routine[] }) {
  const { t } = useTranslation("routines");
  const today = new Date();
  const [year, setYear] = useState(today.getFullYear());
  const [month, setMonth] = useState(today.getMonth());
  const [selectedDay, setSelectedDay] = useState<number | null>(null);

  const scheduleOnly = useMemo(() => routines.filter(isSchedule), [routines]);
  const daysInMonth = getDaysInMonth(year, month);
  const firstDay = getFirstDayOfWeek(year, month);

  const routinesByDate = useMemo(() => {
    const map = new Map<string, Routine[]>();
    for (const r of scheduleOnly) {
      const dateStr = r.nextRunAt;
      if (!dateStr) continue;
      const d = new Date(dateStr);
      if (isNaN(d.getTime())) continue;
      const key = `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
      const arr = map.get(key) || [];
      arr.push(r);
      map.set(key, arr);
    }
    return map;
  }, [scheduleOnly]);

  const monthName = t(`calendar.months.${month}`);
  const dayNames = [0, 1, 2, 3, 4, 5, 6].map((i) => t(`calendar.dayShort.${i}`));

  const prevMonth = () => {
    if (month === 0) {
      setMonth(11);
      setYear(year - 1);
    } else {
      setMonth(month - 1);
    }
    setSelectedDay(null);
  };

  const nextMonth = () => {
    if (month === 11) {
      setMonth(0);
      setYear(year + 1);
    } else {
      setMonth(month + 1);
    }
    setSelectedDay(null);
  };

  const selectedDateKey = selectedDay !== null ? `${year}-${month}-${selectedDay}` : null;
  const selectedRoutines = selectedDateKey ? routinesByDate.get(selectedDateKey) || [] : [];

  const cells: (number | null)[] = [];
  for (let i = 0; i < firstDay; i++) cells.push(null);
  for (let d = 1; d <= daysInMonth; d++) cells.push(d);
  while (cells.length % 7 !== 0) cells.push(null);

  return (
    <div className="flex flex-col gap-6 lg:flex-row">
      <div className="min-w-0 flex-1">
        <div className="mb-4 flex items-center justify-between">
          <IconButton
            label={t("calendar.prevMonth")}
            size="sm"
            onClick={prevMonth}
            icon={
              <svg fill="none" stroke="currentColor" viewBox="0 0 24 24">
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  strokeWidth={2}
                  d="M15 19l-7-7 7-7"
                />
              </svg>
            }
          />
          <h3 className="text-section text-foreground">
            {t("calendar.monthYear", { month: monthName, year })}
          </h3>
          <IconButton
            label={t("calendar.nextMonth")}
            size="sm"
            onClick={nextMonth}
            icon={
              <svg fill="none" stroke="currentColor" viewBox="0 0 24 24">
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  strokeWidth={2}
                  d="M9 5l7 7-7 7"
                />
              </svg>
            }
          />
        </div>

        <div className="grid grid-cols-7 overflow-hidden rounded-t-12 border border-b-0 border-border [&>*:not(:last-child)]:border-r [&>*:not(:last-child)]:border-border">
          {dayNames.map((d) => (
            <div
              key={d}
              className="bg-surface-muted py-2 text-center text-aux text-muted-foreground"
            >
              {d}
            </div>
          ))}
        </div>

        <div className="grid grid-cols-7 overflow-hidden rounded-b-12 border border-border [&>*]:border-border [&>*:not(:nth-child(7n))]:border-r [&>*:not(:nth-last-child(-n+7))]:border-b">
          {cells.map((day, i) => {
            if (day === null) {
              return <div key={`empty-${i}`} className="h-14 bg-surface p-2 sm:h-20" />;
            }

            const key = `${year}-${month}-${day}`;
            const dayRoutines = routinesByDate.get(key) || [];
            const isToday = isSameDay(new Date(year, month, day), today);
            const isSelected = selectedDay === day;

            return (
              <button
                key={`day-${day}`}
                onClick={() => setSelectedDay(selectedDay === day ? null : day)}
                className={`relative flex h-14 flex-col items-start gap-1 bg-surface p-2 text-left transition-colors hover:bg-info-bg sm:h-20 sm:p-2 ${
                  isSelected ? "ring-2 ring-inset ring-ring" : ""
                }`}
              >
                <span
                  className={`inline-flex h-6 w-6 items-center justify-center rounded-full text-badge ${
                    isToday ? "bg-primary text-primary-foreground" : "text-foreground"
                  }`}
                >
                  {day}
                </span>
                {dayRoutines.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    {dayRoutines.slice(0, 3).map((r) => {
                      const trigger = r.trigger as ScheduleTrigger;
                      return (
                        <span
                          key={r.id}
                          role="img"
                          aria-label={scheduleSubtypeLabel(t, trigger)}
                          className={`inline-block h-1.5 w-1.5 rounded-full ${
                            trigger.recurring ? "bg-primary" : "bg-info"
                          }`}
                        />
                      );
                    })}
                    {dayRoutines.length > 3 && (
                      <span className="text-aux text-subtle-foreground">
                        +{dayRoutines.length - 3}
                      </span>
                    )}
                  </div>
                )}
              </button>
            );
          })}
        </div>

        {/* Recurrence must not reach the reader through hue alone. */}
        <div className="mt-3 flex flex-wrap items-center gap-4 text-aux text-muted-foreground">
          <span className="inline-flex items-center gap-1">
            <span className="inline-block h-1.5 w-1.5 rounded-full bg-primary" aria-hidden />
            {t("schedule.subtypeRecurring")}
          </span>
          <span className="inline-flex items-center gap-1">
            <span className="inline-block h-1.5 w-1.5 rounded-full bg-info" aria-hidden />
            {t("schedule.subtypeOneOff")}
          </span>
        </div>
      </div>

      {selectedDay !== null && (
        <Card className="w-full flex-shrink-0 lg:w-72">
          <CardHeader>
            {/* h4, not CardTitle's h3: this panel sits under the calendar's h3. */}
            <h4 className="text-section">
              {t("calendar.selectedHeading", {
                month: monthName,
                day: selectedDay,
                year,
              })}
            </h4>
          </CardHeader>
          <CardContent>
            {selectedRoutines.length === 0 ? (
              <p className="text-ui text-subtle-foreground">{t("calendar.noRoutinesThisDay")}</p>
            ) : (
              <div className="space-y-2">
                {selectedRoutines.map((r) => {
                  const trigger = r.trigger as ScheduleTrigger;
                  return (
                    <div
                      key={r.id}
                      className="flex flex-col gap-1 rounded-8 border border-border p-3"
                    >
                      <div className="flex items-center gap-2">
                        <span
                          className={`inline-block h-2 w-2 rounded-full ${
                            trigger.recurring ? "bg-primary" : "bg-info"
                          }`}
                          aria-hidden
                        />
                        <span className="truncate text-ui text-foreground">
                          {routineDisplayName(r)}
                        </span>
                      </div>
                      <div className="text-aux text-muted-foreground">
                        {trigger.label} · {scheduleSubtypeLabel(t, trigger)} · {actionLabel(r)}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </CardContent>
        </Card>
      )}
    </div>
  );
}

// The friendly replacement for the old data table: every line a guardian reads
// is derived from mechanism (describeTrigger / describeOutcome / describeRun) so
// it can't drift from the schedule. Takes what the toolbar's filter and search
// kept, hides paused routines unless the guardian shows them, then groups the
// rest into "on a schedule" vs "when something happens".
function RoutineCardsView({
  routines,
  hasActiveFilter,
  showPaused,
  onShowPaused,
  onToggle,
  onDelete,
  onError,
}: {
  routines: Routine[];
  hasActiveFilter: boolean;
  showPaused: boolean;
  onShowPaused: () => void;
  onToggle?: (id: string, enabled: boolean) => void;
  onDelete: (id: string) => void;
  onError: (message: string) => void;
}) {
  const { t } = useTranslation("routines");

  // Completed one-off tasks leave the live sections and settle under Done, so
  // past work never crowds what's still scheduled to run.
  const doneRoutines = routines.filter(isCompletedOneOff);
  const live = routines.filter((r) => !isCompletedOneOff(r));
  const hiddenPaused = showPaused ? 0 : live.filter(isPaused).length;
  const shown = showPaused ? live : live.filter((r) => !isPaused(r));
  const scheduleRoutines = shown.filter(isSchedule);
  const eventRoutines = shown.filter(isEventBus);
  const manualRoutines = shown.filter(isManual);

  if (shown.length === 0 && doneRoutines.length === 0 && hiddenPaused === 0) {
    return (
      <div className="rounded-12 border border-border bg-surface-muted/40 px-4 py-12 text-center text-ui text-subtle-foreground">
        {hasActiveFilter ? t("table.emptyFiltered") : t("table.empty")}
      </div>
    );
  }

  return (
    <div className="space-y-8">
      <CardsSection
        title={t("sections.schedule.title")}
        routines={scheduleRoutines}
        onToggle={onToggle}
        onDelete={onDelete}
        onError={onError}
      />
      <CardsSection
        title={t("sections.event.title")}
        routines={eventRoutines}
        onToggle={onToggle}
        onDelete={onDelete}
        onError={onError}
      />
      <CardsSection
        title={t("sections.manual.title")}
        routines={manualRoutines}
        onToggle={onToggle}
        onDelete={onDelete}
        onError={onError}
      />
      {hiddenPaused > 0 && (
        <div className="flex items-center justify-center gap-3 rounded-12 border border-border bg-surface-muted/40 px-4 py-3 text-ui text-muted-foreground">
          <span>{t("paused.hidden", { count: hiddenPaused })}</span>
          <Button variant="outline" size="sm" onClick={onShowPaused}>
            {t("paused.show")}
          </Button>
        </div>
      )}
      <DoneSection
        routines={doneRoutines}
        onToggle={onToggle}
        onDelete={onDelete}
        onError={onError}
      />
    </div>
  );
}

// The list while it loads: one section's heading over its cards.
function RoutineCardsSkeleton({ count }: { count: number }) {
  const { t } = useTranslation("routines");
  return (
    <div role="status" aria-label={t("loading")} className="space-y-3">
      <h2 className="text-section">
        <InlineSkeleton className="h-3.5 w-28" />
      </h2>
      {Array.from({ length: count }, (_, index) => (
        <div
          key={index}
          className="flex items-center justify-between gap-4 rounded-12 border border-border bg-surface px-4 py-3 shadow-1"
        >
          <div className="min-w-0 flex-1">
            <p className="text-section">
              <InlineSkeleton className="h-3.5 w-32" />
            </p>
            <p className="text-aux">
              <InlineSkeleton className="h-3 w-56 max-w-full" />
            </p>
          </div>
          <Skeleton className="h-[var(--control-h-sm)] w-20" />
        </div>
      ))}
    </div>
  );
}

function CardsSection({
  title,
  routines,
  onToggle,
  onDelete,
  onError,
}: {
  title: string;
  routines: Routine[];
  onToggle?: (id: string, enabled: boolean) => void;
  onDelete: (id: string) => void;
  onError: (message: string) => void;
}) {
  if (routines.length === 0) return null;
  return (
    <section className="space-y-3">
      <h2 className="text-section text-foreground">{title}</h2>
      <div className="space-y-3">
        {routines.map((r) => (
          <RoutineCard
            key={r.id}
            routine={r}
            onToggle={onToggle}
            onDelete={onDelete}
            onError={onError}
          />
        ))}
      </div>
    </section>
  );
}

// Done — completed one-off tasks, behind a disclosure that starts collapsed so
// finished work stays reviewable without crowding the live sections.
function DoneSection({
  routines,
  onToggle,
  onDelete,
  onError,
}: {
  routines: Routine[];
  onToggle?: (id: string, enabled: boolean) => void;
  onDelete: (id: string) => void;
  onError: (message: string) => void;
}) {
  const { t } = useTranslation("routines");
  const [open, setOpen] = useState(false);
  if (routines.length === 0) return null;
  return (
    <section className="space-y-3">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className="flex items-center gap-2 rounded-8 text-left focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {open ? (
          <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
        ) : (
          <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
        )}
        <span className="text-section text-foreground">{t("sections.done.title")}</span>
        <Badge variant="muted" className="tabular-nums">
          {routines.length}
        </Badge>
      </button>
      {open && (
        <>
          <p className="text-ui text-muted-foreground">{t("sections.done.subtitle")}</p>
          <div className="space-y-3">
            {routines.map((r) => (
              <RoutineCard
                key={r.id}
                routine={r}
                done
                onToggle={onToggle}
                onDelete={onDelete}
                onError={onError}
              />
            ))}
          </div>
        </>
      )}
    </section>
  );
}

// "Run now": fires the routine's action immediately — real execution, the same
// path as a scheduled fire. The card owns the in-flight state, since the "⋯"
// menu's Run now shares it.
function RunNowButton({
  label,
  disabled,
  inFlight,
  onRun,
}: {
  label: string;
  disabled: boolean;
  inFlight: boolean;
  onRun?: () => void;
}) {
  const { t } = useTranslation("routines");

  // Hidden on phones while idle so the routine name keeps the row's width; the
  // "⋯" menu offers Run now there. It shows during a run so the spinner confirms
  // a run started from the menu.
  return (
    <Button
      variant="outline"
      size="sm"
      onClick={onRun}
      disabled={disabled || inFlight}
      aria-label={
        inFlight ? t("run.loadingLabel", { name: label }) : t("run.ariaLabel", { name: label })
      }
      className={`gap-2 text-muted-foreground ${inFlight ? "" : "max-sm:hidden"}`}
    >
      {inFlight ? (
        <Spinner
          data-icon="inline-start"
          size="sm"
          label={t("run.loadingLabel", { name: label })}
        />
      ) : (
        <Play data-icon="inline-start" className="h-3.5 w-3.5" aria-hidden />
      )}
      {t("run.now")}
    </Button>
  );
}

// "Stop": forces a running routine's run to a terminal "cancelled". Always
// repairs the persisted status (so a run left stuck "running" by a restart
// clears) and kills a live execution if one exists. Replaces "Run now" while the
// routine shows as running.
function StopButton({
  routineId,
  label,
  onError,
}: {
  routineId: string;
  label: string;
  onError: (message: string) => void;
}) {
  const { t } = useTranslation("routines");
  const inFlight = false;
  return (
    <Button
      variant="outline"
      size="sm"
      disabled
      aria-label={
        inFlight ? t("stop.loadingLabel", { name: label }) : t("stop.ariaLabel", { name: label })
      }
      className="gap-2 border-destructive/30 text-destructive-fg hover:bg-destructive/10 hover:text-destructive-fg"
    >
      {inFlight ? (
        <Spinner
          data-icon="inline-start"
          size="sm"
          label={t("stop.loadingLabel", { name: label })}
        />
      ) : (
        <Square data-icon="inline-start" className="h-3.5 w-3.5" aria-hidden />
      )}
      {t("stop.now")}
    </Button>
  );
}

function RoutineCard({
  routine,
  done = false,
  onToggle,
  onDelete,
  onError,
}: {
  routine: Routine;
  // Rendered inside the Done section: the card carries a Done badge and its
  // subline reports when it ran instead of a (nonexistent) next run.
  done?: boolean;
  onToggle?: (id: string, enabled: boolean) => void;
  onDelete: (id: string) => void;
  onError: (message: string) => void;
}) {
  const { t } = useTranslation("routines");

  const triggerPhrase = describeTrigger(routine.trigger);
  const outcomePhrase = describeOutcome(routine);
  const title = routineDisplayName(routine);
  const accessibleName = hasOwnName(routine) ? title : `${triggerPhrase}, ${outcomePhrase}`;

  // Only a truly-running run is stoppable. A pending_approval run has no live
  // process to kill, so it keeps the normal Run-now control.
  const isStoppable = routine.lastRun?.status === "running";
  // A Done card never fires again, so it would carry the mark for good (#345).
  const failed = !done && lastRunFailed(routine);
  // Shown only when the guardian asks for paused routines: drawn faded, marked.
  const paused = !done && isPaused(routine);

  // A routine owned by an app is the app's to remove: the delete control is
  // disabled (and the server refuses it too), so the user can't prune something
  // the app recreates on its next sync.
  const managedBy = routine.managedBy ?? null;
  // Rome's own routine, such as the daily briefs, is shown read-only: it is
  // changed where its record is, and the server refuses the controls too.
  const readOnly = true;

  // Subline: "{cadence} · next run {value}". Only a future next-run is shown, and
  // only its value lands in the primary color (the rest stays muted). relativeTime
  // yields "in 49 minutes" / "tomorrow" / a weekday — peel a leading "in " so the
  // bare value carries the emphasis.
  const nextRel =
    routine.enabled && routine.nextRunAt && !isPast(routine.nextRunAt)
      ? relativeTime(routine.nextRunAt)
      : null;
  const nextRun = nextRel
    ? nextRel.startsWith("in ")
      ? { lead: "next run in ", value: nextRel.slice(3) }
      : { lead: "next run ", value: nextRel }
    : null;

  const runInFlight = false;
  // Two non-overlapping zones: a text-only link that navigates, and a sibling
  // action cluster that never does. The flex gap is dead space between them, so
  // a near-miss on the controls can't trigger navigation.
  return (
    <div className="flex items-center justify-between gap-4 rounded-12 border border-border bg-surface px-4 py-3 shadow-1">
      {/* Left zone — the ONLY navigation target. Wraps text content only; no
          interactive elements live inside the link. */}
      <Link
        to={`/routines/${encodeURIComponent(routine.id)}`}
        aria-label={failed ? t("status.failedAriaLabel", { name: accessibleName }) : accessibleName}
        className="group flex min-w-0 flex-1 items-center gap-3 rounded-8 focus:outline-none focus-visible:ring-2 focus-visible:ring-ring min-h-[var(--control-min-h)]"
      >
        <span
          className={`h-2 w-2 flex-none rounded-full ${
            failed ? "bg-destructive" : routine.enabled ? "bg-success" : "bg-muted-foreground"
          }`}
          aria-hidden
        />
        <div className={cn("min-w-0", paused && "opacity-60")}>
          <div className="flex min-w-0 items-center gap-2">
            <p className="truncate text-section text-foreground group-hover:underline">{title}</p>
            {paused && (
              <Badge variant="muted" className="shrink-0">
                {t("status.paused")}
              </Badge>
            )}
            {done && (
              <Badge variant="success" className="shrink-0">
                <Check aria-hidden />
                {t("done.badge")}
              </Badge>
            )}
            {failed && (
              <Badge variant="destructive" className="shrink-0">
                <X aria-hidden />
                {t("status.failed")}
              </Badge>
            )}
          </div>
          <p className="truncate text-aux text-muted-foreground">
            <span>{triggerPhrase}</span>
            {nextRun && (
              <>
                <span> · {nextRun.lead}</span>
                <span className="text-foreground">{nextRun.value}</span>
              </>
            )}
            {done && routine.lastFiredAt && (
              <span> · {t("done.ranAt", { when: relativeTime(routine.lastFiredAt) })}</span>
            )}
            {managedBy && <span> · {t("managed.badge", { app: managedBy })}</span>}
          </p>
        </div>
      </Link>

      {/* Right zone — actions; never navigates. */}
      <div className="flex flex-none items-center gap-2">
        {isStoppable ? (
          <StopButton routineId={routine.id} label={accessibleName} onError={onError} />
        ) : (
          <RunNowButton
            label={accessibleName}
            disabled={!routine.enabled || readOnly}
            inFlight={runInFlight}

          />
        )}
        <Switch
          checked={routine.enabled}
          disabled={readOnly}
          onCheckedChange={(checked) => onToggle?.(routine.id, checked)}
          aria-label={t("toggle.ariaLabel", { name: accessibleName })}
        />
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <IconButton
              size="sm"
              label={t("menu.ariaLabel")}
              icon={<MoreHorizontal />}
              className="text-muted-foreground hover:text-foreground"
            />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem
              disabled={!routine.enabled || isStoppable || runInFlight || readOnly}

            >
              {t("run.now")}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              disabled={!!managedBy || readOnly}
              onSelect={() => {
                if (!managedBy && !readOnly) onDelete(routine.id);
              }}
            >
              {managedBy ? t("managed.deleteDisabled", { app: managedBy }) : t("delete.menuItem")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </div>
  );
}

// The single confirmation every delete path goes through. It lives on the page
// rather than in a view so Timeline and the card list can't diverge on whether a
// delete is guarded.
function DeleteRoutineDialog({
  open,
  onCancel,
  onConfirm,
}: {
  open: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useTranslation("routines");
  return (
    <Dialog open={open} onClose={onCancel} size="sm" modal>
      <DialogHeader>
        <DialogTitle>{t("delete.dialogTitle")}</DialogTitle>
      </DialogHeader>
      <DialogBody>
        <p className="text-ui text-muted-foreground">{t("delete.dialogBody")}</p>
      </DialogBody>
      <DialogFooter>
        <Button variant="ghost" onClick={onCancel}>
          {t("delete.cancel")}
        </Button>
        <Button variant="destructive" disabled>
          {t("delete.confirm")}
        </Button>
      </DialogFooter>
    </Dialog>
  );
}

const FREQUENCY_CODES = ["DAILY", "WEEKLY", "MONTHLY"] as const;
const WEEKDAY_CODES = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"] as const;
const DEFAULT_SCHEDULE_DELAY_MS = 3 * 60 * 1_000;

function TriggerTilePicker({
  value,
  onChange,
}: {
  value: TriggerType;
  onChange: (t: TriggerType) => void;
}) {
  const { t } = useTranslation("routines");
  const labelId = useId();
  // `size-4`: the tile's title is `text-ui`, and a 20px line box takes the 16px
  // icon step.
  const tiles: { type: TriggerType; icon: React.ReactNode }[] = [
    {
      type: "schedule",
      icon: <Clock className="size-4 flex-shrink-0" aria-hidden />,
    },
    {
      type: "event-bus",
      icon: <Radio className="size-4 flex-shrink-0" aria-hidden />,
    },
    {
      type: "manual",
      icon: <Play className="size-4 flex-shrink-0" aria-hidden />,
    },
  ];

  return (
    <Field>
      <FieldGroupLabel id={labelId}>{t("modal.fields.triggerType")}</FieldGroupLabel>
      <div role="group" aria-labelledby={labelId} className="grid grid-cols-3 gap-2">
        {tiles.map((tile) => (
          <Tile
            key={tile.type}
            selected={value === tile.type}
            onClick={() => onChange(tile.type)}
            icon={tile.icon}
            title={t(`trigger.${tile.type}`)}
            description={t(`modal.triggerDescriptions.${tile.type}`)}
          />
        ))}
      </div>
    </Field>
  );
}

// Searchable combobox over the live action catalog (GET /api/actions). Users
// don't remember action names, so free-typing is only the degraded path (see
// the caller's fallback when the catalog can't be loaded) — the picker is the
// primary way to bind a routine to an action.
function ActionPicker({
  id,
  value,
  entries,
  invalid,
  onSelect,
}: {
  id: string;
  value: string;
  entries: ActionCatalogEntry[];
  invalid?: boolean;
  onSelect: (entry: ActionCatalogEntry) => void;
}) {
  const { t } = useTranslation("routines");
  const [open, setOpen] = useState(false);
  // A modal popover becomes the active scroll-lock boundary while open. Without
  // it, the parent dialog treats the portalled list as outside and cancels wheels.
  return (
    <Popover modal open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          id={id}
          variant="outline"
          role="combobox"
          aria-expanded={open}
          aria-invalid={invalid || undefined}
          align="between"
          className={cn(
            "w-full",
            invalid && "border-destructive focus-visible:ring-destructive/20",
          )}
        >
          {value ? (
            <span className="truncate font-mono">{artifactLocalName(value)}</span>
          ) : (
            <span className="text-muted-foreground">{t("modal.actionPicker.placeholder")}</span>
          )}
          <ChevronsUpDown className="size-4 shrink-0 text-muted-foreground" aria-hidden />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-(--radix-popover-trigger-width) p-0" align="start">
        <Command>
          <CommandInput placeholder={t("modal.actionPicker.searchPlaceholder")} />
          <CommandList>
            <CommandEmpty>{t("modal.actionPicker.empty")}</CommandEmpty>
            <CommandGroup>
              {entries.map((entry) => (
                <CommandItem
                  key={entry.name}
                  // Name + description both feed cmdk's filter so "telegram"
                  // finds send_message even though the name doesn't contain it.
                  value={`${entry.name} ${entry.description}`}
                  onSelect={() => {
                    onSelect(entry);
                    setOpen(false);
                  }}
                >
                  <Check
                    className={cn(
                      "size-4 shrink-0 self-start mt-1",
                      entry.name === value ? "opacity-100" : "opacity-0",
                    )}
                    aria-hidden
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate font-mono text-ui">
                        {artifactLocalName(entry.name)}
                      </span>
                      {entry.ownerType === "app" && (
                        <span className="shrink-0 text-aux text-subtle-foreground">
                          {entry.ownerId}
                        </span>
                      )}
                      {entry.requiresApproval && (
                        <Badge variant="warning" shape="square" className="shrink-0">
                          {t("modal.actionPicker.needsApproval")}
                        </Badge>
                      )}
                    </div>
                    <div className="truncate text-aux text-muted-foreground">
                      {entry.description}
                    </div>
                  </div>
                </CommandItem>
              ))}
            </CommandGroup>
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

// Cheat sheet for the selected action's arguments, rendered from its JSON
// Schema so the user can fill the args field without leaving the modal.
function ActionArgsHelp({ action }: { action: ActionCatalogEntry }) {
  const { t } = useTranslation("routines");
  const schema = action.inputSchema;
  const properties = Object.entries(schema?.properties ?? {});
  const required = new Set(schema?.required ?? []);
  return (
    <div className="space-y-2 rounded-12 bg-surface-muted p-3">
      <p className="text-aux text-muted-foreground">{action.description}</p>
      {properties.length === 0 ? (
        <p className="text-aux text-muted-foreground">{t("modal.actionPicker.noArgs")}</p>
      ) : (
        <ul className="space-y-1">
          {properties.map(([name, prop]) => (
            <li key={name} className="text-aux">
              <span className="font-mono text-foreground">{name}</span>
              <span className="text-muted-foreground"> · {describeArgType(prop)}</span>
              {required.has(name) && (
                <span className="text-destructive"> · {t("modal.actionPicker.required")}</span>
              )}
              {typeof prop.description === "string" && prop.description && (
                <span className="text-muted-foreground"> — {prop.description}</span>
              )}
              {Array.isArray(prop.enum) && prop.enum.length > 0 && (
                <span className="text-muted-foreground">
                  {" "}
                  ({t("modal.actionPicker.oneOf")} {prop.enum.map(String).join(", ")})
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** Which of a service's accounts an event or an action is about. */
function AccountField({
  id,
  label,
  accounts,
  value,
  onChange,
}: {
  id: string;
  label: string;
  accounts: readonly string[];
  value: string;
  onChange: (account: string) => void;
}) {
  const { t } = useTranslation("routines");
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <Select value={value} onValueChange={onChange}>
        <SelectTrigger id={id}>
          <SelectValue placeholder={t("modal.placeholders.account")} />
        </SelectTrigger>
        <SelectContent>
          {accounts.map((account) => (
            <SelectItem key={account} value={account}>
              {account}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}


function CreateRoutineModal({ onClose, actionCatalog }: {
  onClose: () => void;
  actionCatalog?: ActionCatalogEntry[];
}) {
  const { t } = useTranslation("routines");
  const scheduleSubtypeLabelId = useId();
  const actionsLoading = false;
  const actionsError = actionCatalog === undefined ? t("unavailable") : null;
  const eventAccounts: string[] = [];
  const [actionAccounts, setActionAccounts] = useState<string[]>([]);
  const actionsByName = useMemo(
    () => new Map((actionCatalog ?? []).map((a) => [a.name, a])),
    [actionCatalog],
  );
  // The last args template this modal seeded. Comparing against it tells us
  // whether the user has hand-edited the args, so switching actions can safely
  // replace an untouched template without ever clobbering typed input.
  const lastSeededArgs = useRef("{}");
  // Snapshot these when the modal opens so a fresh one-off is immediately
  // usable without picking a date or replacing a stale hard-coded time.
  const defaultSchedule = useMemo(() => {
    const now = new Date();
    const requestedTime = new Date(now.getTime() + DEFAULT_SCHEDULE_DELAY_MS);
    const endOfToday = new Date(now);
    endOfToday.setHours(23, 59, 0, 0);
    // Keep the default on today even when the three-minute offset crosses
    // midnight. 23:59 is the latest value the minute-precision input can hold.
    const scheduledTime = requestedTime > endOfToday ? endOfToday : requestedTime;
    return {
      localTime: format(scheduledTime, "HH:mm"),
      startDate: format(scheduledTime, "yyyy-MM-dd"),
    };
  }, []);

  const [values, setValues] = useState({
      name: "",
      triggerType: "schedule" as TriggerType,
      scheduleSubtype: "one-off" as "one-off" | "recurring",
      tzid: Intl.DateTimeFormat().resolvedOptions().timeZone,
      localTime: defaultSchedule.localTime,
      startDate: defaultSchedule.startDate,
      frequency: "WEEKLY",
      selectedDays: [] as string[],
      dayOfMonth: "1",
      eventName: "",
      eventAccount: "",
      sourcePattern: "",
      actionName: "",
      actionAccount: "",
      argsText: "{}",
      cron: "",
    });
  const [mode, setMode] = useState<"daily" | "reminder" | "cron" | "custom">("custom");
  const [touched, setTouched] = useState<Partial<Record<keyof typeof values, boolean>>>({});
  const { triggerType, scheduleSubtype, frequency, actionName } = values;
  const selectedAction = actionsByName.get(actionName.trim());
  const pickerAvailable = (actionCatalog?.length ?? 0) > 0;
  function setFieldValue<K extends keyof typeof values>(key: K, value: typeof values[K]) {
    setValues(current => ({...current, [key]: value}));
  }
  function touch(key: keyof typeof values) {
    setTouched(current => ({...current, [key]: true}));
  }
  const errors: Partial<Record<keyof typeof values, string>> = {};
  if (!values.name.trim()) errors.name = t("modal.errors.nameRequired");
  if (!actionName.trim()) errors.actionName = t("modal.errors.nameRequired");
  else if (pickerAvailable && !selectedAction) errors.actionName = t("modal.errors.unknownAction", {name: actionName});
  if (!values.eventName.trim()) errors.eventName = t("modal.errors.eventNameRequired");
  if (!values.startDate) errors.startDate = t("modal.errors.startDateRequired");
  if (!values.selectedDays.length) errors.selectedDays = t("modal.errors.weekdayRequired");
  if (!/^(?:[1-9]|[12][0-9]|3[01])$/.test(values.dayOfMonth)) errors.dayOfMonth = t("modal.errors.dayOfMonthRequired");
  try {
    const args = JSON.parse(values.argsText);
    if (!args || typeof args !== "object" || Array.isArray(args)) errors.argsText = t("modal.errors.argsObject");
  } catch {
    errors.argsText = t("modal.errors.invalidJson");
  }

  // Another action may be another service's, whose accounts are its own.
  function forgetActionAccount() {
    setFieldValue("actionAccount", "");
    setActionAccounts([]);

  }

  return (
    <Dialog open onClose={onClose} ariaLabel={t("modal.title")} size="md">
      <DialogHeader onClose={onClose} closeLabel={t("modal.cancel")}>
        <DialogTitle>{t("modal.title")}</DialogTitle>
      </DialogHeader>

      <DialogBody>
              <div className="space-y-4">
                <TriggerTilePicker
                  value={triggerType}
                  onChange={(v) => setFieldValue("triggerType", v)}
                />

                <Field>
                        <FieldLabel htmlFor="routine-name">{t("modal.fields.name")}</FieldLabel>
                        <Input
                          id="routine-name" name="title"
                          value={values.name}
                          onChange={(e) => setFieldValue("name", e.target.value)}
                          onBlur={() => touch("name")}
                          placeholder={t("modal.placeholders.name")}
                          aria-invalid={touched.name && !!errors.name || undefined}
                        />
                        <FieldError errors={touched.name && errors.name ? [{message: errors.name}] : undefined} />
                      </Field>

                {triggerType === "schedule" && (
                  <>
                    <Field>
                      <FieldLabel htmlFor="pa-schedule">{t("pa.schedule")}</FieldLabel>
                      <select id="pa-schedule" name="schedule" className="rounded-8 border border-border bg-surface p-2 text-ui"
                        value={mode} onChange={event => {
                          const choice = event.target.value;
                          if (choice === "daily" || choice === "reminder" || choice === "cron" || choice === "custom") setMode(choice);
                        }}>
                        <option value="custom">{t("modal.fields.scheduleSubtype")}</option>
                        {(["daily","reminder","cron"] as const).map(kind => <option key={kind} value={kind}>{t(kind)}</option>)}
                      </select>
                    </Field>
                    {mode === "cron" ? (
                      <Input aria-label={t("cron")} name="cron" placeholder="0 8 * * 1-5" value={values.cron}
                        onChange={e => setFieldValue("cron", e.target.value)} />
                    ) : mode === "reminder" ? (
                      <Input type="datetime-local" aria-label={t("reminder")} value={values.startDate + "T" + values.localTime}
                        onChange={e => {
                          const [startDate, localTime] = e.target.value.split("T");
                          setValues(current => ({...current, startDate, localTime: localTime ?? ""}));
                        }} />
                    ) : mode === "daily" ? (
                      <Input type="time" aria-label={t("localTime")} value={values.localTime} onChange={e => setFieldValue("localTime", e.target.value)} />
                    ) : (
                  <>
                    <Field>
                      <FieldGroupLabel id={scheduleSubtypeLabelId}>
                        {t("modal.fields.scheduleSubtype")}
                      </FieldGroupLabel>
                      <div
                        role="group"
                        aria-labelledby={scheduleSubtypeLabelId}
                        className="flex gap-2"
                      >
                        {(["one-off", "recurring"] as const).map((opt) => {
                          const selected = scheduleSubtype === opt;
                          const selectedClass =
                            opt === "recurring"
                              ? "bg-brand/15 text-brand ring-1 ring-brand/30 hover:bg-brand/15"
                              : "bg-info-bg text-info-fg ring-1 ring-info-border hover:bg-info-bg";
                          return (
                            <Button
                              key={opt}
                              variant="secondary"
                              onClick={() => setFieldValue("scheduleSubtype", opt)}
                              className={selected ? selectedClass : "text-muted-foreground"}
                            >
                              {t(`schedule.subtype${opt === "recurring" ? "Recurring" : "OneOff"}`)}
                            </Button>
                          );
                        })}
                      </div>
                    </Field>

                    <Field>
                          <FieldLabel htmlFor="routine-tzid">
                            {t("modal.fields.timezone")}
                          </FieldLabel>
                          <Input
                            id="routine-tzid"
                            value={values.tzid}
                            onChange={(e) => setFieldValue("tzid", e.target.value)}
                            onBlur={() => touch("tzid")}
                          />
                        </Field>

                    <div className="grid grid-cols-2 gap-3">
                      <Field>
                            <FieldLabel htmlFor="routine-localtime">
                              {t("modal.fields.localTime")}
                            </FieldLabel>
                            <Input
                              id="routine-localtime"
                              type="time"
                              value={values.localTime}
                              onChange={(e) => setFieldValue("localTime", e.target.value)}
                              onBlur={() => touch("localTime")}
                              className="appearance-none bg-background [&::-webkit-calendar-picker-indicator]:hidden [&::-webkit-calendar-picker-indicator]:appearance-none"
                            />
                          </Field>
                      {scheduleSubtype === "one-off" && (
                        <Field>
                                <FieldLabel htmlFor="routine-startdate">
                                  {t("modal.fields.startDate")}
                                </FieldLabel>
                                <DatePickerInput
                                  id="routine-startdate"
                                  value={values.startDate}
                                  onChange={(next) => setFieldValue("startDate", next)}
                                  onBlur={() => touch("startDate")}
                                  invalid={touched.startDate && !!errors.startDate}
                                  placeholder={t("modal.placeholders.startDate")}
                                />
                                <FieldError
                                  errors={touched.startDate && errors.startDate ? [{message: errors.startDate}] : undefined}
                                />
                              </Field>
                      )}
                    </div>

                    {scheduleSubtype === "recurring" && (
                      <div className="space-y-3 rounded-12 bg-surface-muted p-4">
                        <Field>
                              <FieldLabel htmlFor="routine-frequency">
                                {t("modal.fields.frequency")}
                              </FieldLabel>
                              <Select value={values.frequency} onValueChange={(next) => setFieldValue("frequency", next)}>
                                <SelectTrigger id="routine-frequency" className="w-full">
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  {FREQUENCY_CODES.map((code) => (
                                    <SelectItem key={code} value={code}>
                                      {t(`frequencies.${code}`)}
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                            </Field>

                        {frequency === "WEEKLY" && (
                          (() => {
                              const days = values.selectedDays;
                              const toggleDay = (code: string) => {
                                setFieldValue("selectedDays",
                                  days.includes(code)
                                    ? days.filter((d) => d !== code)
                                    : [...days, code],
                                );
                                touch("selectedDays");
                              };
                              return (
                                <Field>
                                  <FieldLabel>{t("modal.fields.daysOfWeek")}</FieldLabel>
                                  <div className="flex flex-wrap gap-1">
                                    {WEEKDAY_CODES.map((code) => (
                                      <Button
                                        key={code}
                                        size="sm"
                                        variant={days.includes(code) ? "default" : "secondary"}
                                        onClick={() => toggleDay(code)}
                                      >
                                        {t(`weekdays.${code}`)}
                                      </Button>
                                    ))}
                                  </div>
                                  <FieldError
                                    errors={touched.selectedDays && errors.selectedDays ? [{message: errors.selectedDays}] : undefined}
                                  />
                                </Field>
                              );
                          })()
                        )}

                        {frequency === "MONTHLY" && (
                          <Field>
                                  <FieldLabel htmlFor="routine-daymonth">
                                    {t("modal.fields.dayOfMonth")}
                                  </FieldLabel>
                                  <Input
                                    id="routine-daymonth"
                                    type="number"
                                    min={1}
                                    max={31}
                                    value={values.dayOfMonth}
                                    onChange={(e) => setFieldValue("dayOfMonth", e.target.value)}
                                    onBlur={() => touch("dayOfMonth")}
                                    aria-invalid={touched.dayOfMonth && !!errors.dayOfMonth || undefined}
                                  />
                                  <FieldError
                                    errors={touched.dayOfMonth && errors.dayOfMonth ? [{message: errors.dayOfMonth}] : undefined}
                                  />
                                </Field>
                        )}
                      </div>
                    )}
                  </>
                    )}
                  </>
                )}

                {triggerType === "event-bus" && (
                  <>
                    <Field>
                            <FieldLabel htmlFor="routine-eventname">
                              {t("modal.fields.eventName")}
                            </FieldLabel>
                            <Input
                              id="routine-eventname"
                              value={values.eventName}
                              onChange={(e) => {
                                setFieldValue("eventName", e.target.value);
                                setFieldValue("eventAccount", "");

                              }}
                              onBlur={() => touch("eventName")}
                              placeholder={t("modal.placeholders.eventName")}
                              className="font-mono"
                              aria-invalid={touched.eventName && !!errors.eventName || undefined}
                            />
                            <p className="text-aux text-muted-foreground">
                              {t("modal.hints.eventName")}
                            </p>
                            <FieldError errors={touched.eventName && errors.eventName ? [{message: errors.eventName}] : undefined} />
                          </Field>
                    {eventAccounts.length > 0 && (
                      <AccountField
                            id="routine-eventaccount"
                            label={t("modal.fields.eventAccount")}
                            accounts={eventAccounts}
                            value={values.eventAccount}
                            onChange={(next) => setFieldValue("eventAccount", next)}
                          />
                    )}
                    <Field>
                          <FieldLabel htmlFor="routine-sourcepattern">
                            {t("modal.fields.sourcePattern")}
                          </FieldLabel>
                          <Input
                            id="routine-sourcepattern"
                            value={values.sourcePattern}
                            onChange={(e) => setFieldValue("sourcePattern", e.target.value)}
                            onBlur={() => touch("sourcePattern")}
                            placeholder={t("modal.placeholders.sourcePattern")}
                            className="font-mono"
                          />
                          <p className="text-aux text-muted-foreground">
                            {t("modal.hints.sourcePattern")}
                          </p>
                        </Field>
                  </>
                )}

                {triggerType === "manual" && (
                  <p className="text-ui text-muted-foreground">{t("modal.hints.manual")}</p>
                )}

                <Field>
                        <FieldLabel htmlFor="routine-actionname">
                          {t("modal.fields.actionName")}
                        </FieldLabel>
                        {actionsLoading ? (
                          <Button
                            id="routine-actionname"
                            variant="outline"
                            disabled
                            aria-label={t("modal.actionPicker.loading")}
                            align="between"
                            className="w-full"
                          >
                            <span aria-hidden className="text-muted-foreground">
                              {t("modal.actionPicker.loading")}
                            </span>
                            <Spinner label={t("modal.actionPicker.loading")} />
                          </Button>
                        ) : pickerAvailable ? (
                          <ActionPicker
                            id="routine-actionname"
                            value={values.actionName}
                            entries={actionCatalog ?? []}
                            invalid={touched.actionName && !!errors.actionName}
                            onSelect={(entry) => {
                              setFieldValue("actionName", entry.name);
                              forgetActionAccount();
                              touch("actionName");
                              // Seed the args template only while the user
                              // hasn't typed their own args (still empty, "{}",
                              // or exactly the previous seed).
                              const currentArgs = values.argsText.trim();
                              const untouched =
                                currentArgs === "" ||
                                currentArgs === "{}" ||
                                currentArgs === lastSeededArgs.current;
                              if (untouched) {
                                const template = buildArgsTemplate(entry.inputSchema);
                                lastSeededArgs.current = template;
                                setFieldValue("argsText", template);
                              }
                            }}
                          />
                        ) : (
                          <>
                            <Input
                              id="routine-actionname"
                              value={values.actionName}
                              onChange={(e) => {
                                setFieldValue("actionName", e.target.value);
                                forgetActionAccount();
                              }}
                              onBlur={() => touch("actionName")}
                              placeholder={t("modal.placeholders.actionName")}
                              className="font-mono"
                              aria-invalid={touched.actionName && !!errors.actionName || undefined}
                            />
                            {actionsError != null && (
                              <p className="text-aux text-muted-foreground">
                                {t("modal.actionPicker.listUnavailable")}
                              </p>
                            )}
                          </>
                        )}
                        <FieldError errors={touched.actionName && errors.actionName ? [{message: errors.actionName}] : undefined} />
                      </Field>

                {actionAccounts.length > 0 && (
                  <AccountField
                        id="routine-actionaccount"
                        label={t("modal.fields.actionAccount")}
                        accounts={actionAccounts}
                        value={values.actionAccount}
                        onChange={(next) => setFieldValue("actionAccount", next)}
                      />
                )}

                {selectedAction && <ActionArgsHelp action={selectedAction} />}

                <Field>
                        <div className="flex items-center justify-between">
                          <FieldLabel htmlFor="routine-args">
                            {t("modal.fields.argsJson")}
                          </FieldLabel>
                          {selectedAction && selectedAction.inputSchema != null && (
                            <Button
                              size="xs"
                              variant="ghost"
                              className="text-muted-foreground"
                              onClick={() => {
                                const template = buildArgsTemplate(selectedAction.inputSchema);
                                lastSeededArgs.current = template;
                                setFieldValue("argsText", template);
                              }}
                            >
                              {t("modal.actionPicker.insertTemplate")}
                            </Button>
                          )}
                        </div>
                        <Textarea
                          id="routine-args"
                          value={values.argsText}
                          onChange={(e) => setFieldValue("argsText", e.target.value)}
                          onBlur={() => touch("argsText")}
                          rows={3}
                          placeholder={t("modal.placeholders.argsJson")}
                          className="font-mono"
                          aria-invalid={touched.argsText && !!errors.argsText || undefined}
                        />
                        <FieldError errors={touched.argsText && errors.argsText ? [{message: errors.argsText}] : undefined} />
                      </Field>

                <section className="rounded-12 border border-border bg-surface-muted p-3 wrap-anywhere">
                  <h3 className="text-aux text-muted-foreground">{t("preview")}</h3>
                  <strong>{values.name.trim() || t("untitled")}</strong>
                  <p>{triggerType !== "schedule" ? values.eventName || t("trigger." + triggerType)
                    : mode === "cron" ? values.cron || "—"
                    : mode === "daily" ? values.localTime
                    : mode === "reminder" || scheduleSubtype === "one-off" ? values.startDate + " " + values.localTime
                    : [frequency, frequency === "WEEKLY" ? values.selectedDays.join(", ") : frequency === "MONTHLY" ? values.dayOfMonth : "", values.localTime, values.tzid].join(" ")}</p>
                </section>
                <p role="status" className="text-aux text-muted-foreground">{t("unavailable")}</p>
              </div>
      </DialogBody>

      <DialogFooter>
        <Button variant="ghost" onClick={onClose}>
          {t("modal.cancel")}
        </Button>
        <Button type="submit" disabled>{t("modal.submit")}</Button>
      </DialogFooter>
    </Dialog>
  );
}

export default function RoutinesPage() {
  const { t } = useTranslation("routines");
  const { routines: routineData, isLoading: loading, error: loadError, refetch } = useRoutines();
  const routines = routineData ?? [];
  const skeletonCards = 3;
  const [view, setView] = useState<ViewMode>("table");
  const [showCreate, setShowCreate] = useState(false);
  const [tableFilter, setTableFilter] = useState<TableFilter>("all");
  const [tableSearch, setTableSearch] = useState("");
  // Paused routines stay out of the list until the guardian shows them.
  const [showPaused, setShowPaused] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  // Every delete path routes through this one id, so the confirmation can't be
  // skipped by whichever view the guardian happens to be on.
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);

  const viewOptions: {
    value: ViewMode;
    label: string;
    icon: React.ReactNode;
  }[] = [
    {
      value: "table",
      label: t("tabs.list"),
      icon: <ListIcon aria-hidden />,
    },
    {
      value: "calendar",
      label: t("tabs.calendar"),
      icon: <CalendarIcon aria-hidden />,
    },
    {
      value: "timeline",
      label: t("tabs.timeline"),
      icon: <AlignLeft aria-hidden />,
    },
  ];

  const stateOptions: { value: TableFilter; label: string }[] = [
    { value: "all", label: t("filter.all") },
    { value: "failing", label: t("filter.failing") },
  ];
  const triggerOptions: { value: TableFilter; label: string }[] = [
    { value: "schedule", label: t("filter.schedule") },
    { value: "event-bus", label: t("filter.eventBus") },
    { value: "manual", label: t("filter.manual") },
  ];
  const filterLabel = [...stateOptions, ...triggerOptions].find(
    (o) => o.value === tableFilter,
  )?.label;

  // The menu's count and the list's "hidden" line read the same routines: what
  // the filter and search keep, outside Done.
  const listed = useMemo(
    () => filterRoutines(routineData ?? [], tableFilter, tableSearch),
    [routineData, tableFilter, tableSearch],
  );
  const pausedCount = listed.filter(isPaused).length;

  const nonScheduleSelected =
    view !== "table" && routines.length > 0 && routines.every((r) => !isSchedule(r));

  return (
    <PageShell>
      <PageBody>
        {/* Header sits above the load switch, so a slow or failed list read
            leaves the page identity and the create action in place instead of
            blanking the whole route. */}
        <PageHeader
          title={t("header.title")}
          actions={
            <Button data-new-routine aria-label={t("header.createButton")} onClick={() => setShowCreate(true)}>
              <Plus className="size-4" aria-hidden />
              <span className="hidden sm:inline">{t("header.createButton")}</span>
            </Button>
          }
        />

        {actionError && (
          <div
            role="alert"
            className="flex items-start justify-between gap-3 rounded-12 bg-destructive-bg px-4 py-3 text-ui text-destructive-fg"
          >
            <span>{actionError}</span>
            <button
              type="button"
              onClick={() => setActionError(null)}
              className="text-destructive-fg/70 hover:text-destructive-fg"
              aria-label={t("errors.dismiss")}
            >
              ×
            </button>
          </div>
        )}

        {!loading && loadError ? (
          // A failed list read must not fall through to the success layout: an
          // empty list and an unread list look identical there, and the routines
          // are still firing on the server.
          <Alert data-routines-unavailable variant="destructive">
            <AlertTitle>{t("unavailable")}</AlertTitle>
            <AlertDescription>
              <Button type="button" variant="outline" size="sm" onClick={() => void refetch()}>
                {t("errors.retry")}
              </Button>
            </AlertDescription>
          </Alert>
        ) : (
          <>
            <StatsBar routines={routines} loading={loading} />

            <div className="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center sm:justify-between">
              <SegmentedControl
                aria-label={t("tabs.viewLabel")}
                value={view}
                onValueChange={(v: string) => setView(v as ViewMode)}
                options={viewOptions}
                className="self-start"
              />

              {view === "table" && (
                <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button variant="outline" align="between" className="gap-2">
                        <span className="flex items-center gap-2 text-muted-foreground">
                          <Filter className="size-4" aria-hidden />
                          <span className="text-foreground">{filterLabel}</span>
                          {showPaused && <Badge variant="muted">{t("filter.withPaused")}</Badge>}
                        </span>
                        <ChevronDown className="size-4 text-muted-foreground" aria-hidden />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="start" className="min-w-56">
                      <DropdownMenuRadioGroup
                        value={tableFilter}
                        onValueChange={(v) => setTableFilter(v as TableFilter)}
                      >
                        <DropdownMenuLabel>{t("filter.stateGroup")}</DropdownMenuLabel>
                        {stateOptions.map((opt) => (
                          <DropdownMenuRadioItem key={opt.value} value={opt.value}>
                            {opt.label}
                          </DropdownMenuRadioItem>
                        ))}
                        <DropdownMenuLabel>{t("filter.triggerGroup")}</DropdownMenuLabel>
                        {triggerOptions.map((opt) => (
                          <DropdownMenuRadioItem key={opt.value} value={opt.value}>
                            {opt.label}
                          </DropdownMenuRadioItem>
                        ))}
                      </DropdownMenuRadioGroup>
                      <DropdownMenuSeparator />
                      {/* The whole row toggles and the menu stays open, so the switch shows the result. */}
                      <DropdownMenuItem
                        role="menuitemcheckbox"
                        aria-checked={showPaused}
                        onSelect={(event) => {
                          event.preventDefault();
                          setShowPaused((shown) => !shown);
                        }}
                        className="justify-between gap-3"
                      >
                        <span className="flex flex-col">
                          <span>{t("filter.showPaused")}</span>
                          <span className="text-aux text-muted-foreground">
                            {t("filter.pausedCount", { count: pausedCount })}
                          </span>
                        </span>
                        <Switch
                          size="sm"
                          checked={showPaused}
                          tabIndex={-1}
                          aria-hidden
                          className="pointer-events-none"
                        />
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>

                  <div className="relative">
                    <div className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted-foreground">
                      <Search className="h-4 w-4" aria-hidden />
                    </div>
                    <Input
                      placeholder={t("table.filterPlaceholder")}
                      value={tableSearch}
                      onChange={(e) => setTableSearch(e.target.value)}
                      className="pl-8 sm:w-64"
                    />
                  </div>
                </div>
              )}
            </div>

            {nonScheduleSelected && (
              <div className="rounded-12 border border-border bg-surface-muted/60 px-4 py-3 text-ui text-muted-foreground">
                {t(`${view}.scheduleOnly`)}
              </div>
            )}

            {loading && <RoutineCardsSkeleton count={skeletonCards} />}
            {!loading && view === "timeline" && (
              <TimelineView
                routines={routines}

                onDelete={setPendingDelete}
              />
            )}
            {!loading && view === "calendar" && <CalendarView routines={routines} />}
            {!loading && view === "table" && (
              <RoutineCardsView
                routines={listed}
                hasActiveFilter={tableSearch.trim() !== "" || tableFilter !== "all"}
                showPaused={showPaused}
                onShowPaused={() => setShowPaused(true)}

                onDelete={setPendingDelete}
                onError={setActionError}
              />
            )}
          </>
        )}
      </PageBody>

      <DeleteRoutineDialog
        open={pendingDelete !== null}
        onCancel={() => setPendingDelete(null)}
        onConfirm={() => {
          const id = pendingDelete;
          setPendingDelete(null);

        }}
      />

      {showCreate && (
        <CreateRoutineModal onClose={() => setShowCreate(false)} />
      )}
    </PageShell>
  );
}
