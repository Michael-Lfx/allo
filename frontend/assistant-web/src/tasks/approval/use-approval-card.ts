import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ApprovalCardStatus, ApprovalRecord } from "./derive-card-status";
import { deriveCardStatus, isTerminalCardStatus, recordOfCard } from "./derive-card-status";

type Intent = "approve" | "reject";

/** The approval as the card's message shows it. Rome rewrites the message each time the approval changes. */
export interface ShownApproval {
  status: ApprovalCardStatus;
  /** Never in the message, which a visitor may read: the outer card hands its read to the inner one. */
  executionError?: string;
  resolvedBy?: string;
}

export interface UseApprovalCardArgs {
  approvalId: string;
  shown: ShownApproval;
  disabled: boolean;
  answer?: (choice: "approve" | "decline") => void;
  onResolved?: () => void;
}

export interface UseApprovalCardResult {
  status: ApprovalCardStatus;
  isTerminal: boolean;
  /** The approval as it stands, once known: the message says so, or the server answered. */
  record: ApprovalRecord | null;
  submitting: Intent | null;
  submitError: string | null;
  submit: (intent: Intent) => Promise<void>;
}

// The PA queue owns acceptance and reconciliation. An intent cannot advance
// the displayed status. Only a new authoritative snapshot can do that.
export function useApprovalCard({
  approvalId,
  shown,
  onResolved,
  disabled,
  answer,
}: UseApprovalCardArgs): UseApprovalCardResult {
  const { t } = useTranslation("chat");
  const [submitting, setSubmitting] = useState<Intent | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const record = recordOfCard(approvalId, shown);
  const status = deriveCardStatus(shown.status, record);
  const isTerminal = isTerminalCardStatus(status);
  const resolvedFiredRef = useRef(false);
  const mountedRef = useRef(true);

  // Stabilize onResolved via a ref so the effects below don't re-run just
  // because the parent passed a new closure.
  const onResolvedRef = useRef(onResolved);
  useEffect(() => {
    onResolvedRef.current = onResolved;
  }, [onResolved]);
  const isTerminalRef = useRef(isTerminal);
  const statusRef = useRef(status);
  const recordRef = useRef(record);
  isTerminalRef.current = isTerminal;
  statusRef.current = status;
  recordRef.current = record;
  useEffect(() => {
    mountedRef.current = true;
    resolvedFiredRef.current = false;
    return () => {
      mountedRef.current = false;
    };
  }, [approvalId]);

  useEffect(() => {
    if (!isTerminal || resolvedFiredRef.current) return;
    resolvedFiredRef.current = true;
    onResolvedRef.current?.();
  }, [isTerminal, approvalId]);

  const submit = async (intent: Intent) => {
    if (!mountedRef.current || disabled || !answer || submitting || !approvalId) return;
    if (isTerminalRef.current || statusRef.current !== "pending" || recordRef.current?.id !== approvalId) return;
    setSubmitting(intent);
    setSubmitError(null);
    try {
      answer(intent === "approve" ? "approve" : "decline");
    } catch {
      setSubmitError(
        t(
          intent === "approve"
            ? "approvals.errors.approveFallback"
            : "approvals.errors.rejectFallback",
        ),
      );
    } finally {
      setSubmitting(null);
    }
  };

  return { status, isTerminal, record, submitting, submitError, submit };
}
