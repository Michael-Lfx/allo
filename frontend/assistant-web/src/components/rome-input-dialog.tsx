"use client";

import { useEffect, useId, useRef, type ReactNode } from "react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RomeLogo } from "./logo";
import { Button } from "@flowy/design-system";
import { Dialog, DialogDescription, DialogTitle } from "@flowy/design-system";
import { Field, FieldLabel } from "@flowy/design-system";
import { Input } from "@flowy/design-system";

interface RomeInputDialogProps {
  cancelLabel?: string;
  confirmLabel: string;
  description?: string;
  error?: string | null;
  initialValue: string;
  icon?: ReactNode;
  inputLabel: string;
  inputPlaceholder?: string;
  onCancel: () => void;
  onConfirm?: (value: string) => void;
  open: boolean;
  title: string;
  /** Optional content rendered below the input (e.g. a sync-source picker). */
  children?: ReactNode;
}

export function RomeInputDialog({
  cancelLabel,
  confirmLabel,
  description,
  error,
  initialValue,
  icon,
  inputLabel,
  inputPlaceholder,
  onCancel,
  onConfirm,
  open,
  title,
  children,
}: RomeInputDialogProps) {
  const { t } = useTranslation("files");
  const resolvedCancelLabel = cancelLabel ?? t("dialog.cancel");
  const errorId = useId();
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [value, setValue] = useState(initialValue);
  const name = useId();

  // The dialog is reused across open/close cycles; re-seed the field whenever it
  // reopens (or the caller's initial value changes) so stale input never lingers.
  useEffect(() => {
    if (open) {
      setValue(initialValue);
    }
  }, [open, initialValue]);

  // Dialog.initialFocusRef calls focus() but not select(); for a rename-style
  // flow we want the whole value selected so the user can type to replace.
  useEffect(() => {
    if (open) {
      // Defer until Radix has handed focus over.
      const id = requestAnimationFrame(() => inputRef.current?.select());
      return () => cancelAnimationFrame(id);
    }
  }, [open]);

  return (
    <Dialog
      open={open}
      onClose={onCancel}
      size="sm"
      ariaLabel={title}
      initialFocusRef={inputRef}
      className="p-6"
      aria-describedby={error ? errorId : undefined}
    >
      <form
        onSubmit={(event) => {
          event.preventDefault();
          onConfirm?.(value);
        }}
      >
        <div>
          <div className="mb-2">
            {icon ?? <RomeLogo className="block h-8 w-8 text-foreground" aria-hidden />}
          </div>
          <DialogTitle>{title}</DialogTitle>
          {description ? (
            <DialogDescription className="mt-2">{description}</DialogDescription>
          ) : (
            <DialogDescription className="sr-only">{title}</DialogDescription>
          )}
        </div>

        <div className="mt-5">
              <Field>
                <FieldLabel htmlFor={name}>{inputLabel}</FieldLabel>
                <Input
                  ref={inputRef}
                  id={name}
                  name={name}
                  placeholder={inputPlaceholder}
                  value={value}
                  onChange={(event) => setValue(event.target.value)}
                  aria-describedby={error ? errorId : undefined}
                />
              </Field>
          {error && (
            <p id={errorId} role="alert" className="mt-1 text-ui text-destructive-fg">
              {error}
            </p>
          )}
        </div>

        {children ? <div className="mt-4">{children}</div> : null}

        <div className="mt-6 flex justify-end gap-2">
          <Button type="button" variant="outline" onClick={onCancel}>
            {resolvedCancelLabel}
          </Button>
          <Button type="submit" disabled={!onConfirm}>{confirmLabel}</Button>
        </div>
      </form>
    </Dialog>
  );
}
