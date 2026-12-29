"use client";

import { useEffect, useState, useId, useRef, type ReactNode } from "react";
import { Button } from "./button";
import { Dialog, DialogDescription, DialogTitle } from "./dialog";
import { Field, FieldLabel } from "./field";
import { Input } from "./input";

interface InputDialogProps {
  cancelLabel: string;
  confirmLabel: string;
  description?: string;
  error?: string | null;
  initialValue: string;
  icon?: ReactNode;
  inputLabel: string;
  inputPlaceholder?: string;
  onCancel: () => void;
  onConfirm: (value: string) => void;
  open: boolean;
  title: string;
  /** Optional content rendered below the input (e.g. a sync-source picker). */
  children?: ReactNode;
}

export function InputDialog({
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
}: InputDialogProps) {
  const errorId = useId();
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [value, setValue] = useState(initialValue);
  const fieldId = useId();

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
          onConfirm(value);
        }}
      >
        <div>
          <div className="mb-2">
            {icon}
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
                <FieldLabel htmlFor={fieldId}>{inputLabel}</FieldLabel>
                <Input
                  ref={inputRef}
                  id={fieldId}
                  name={fieldId}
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
            {cancelLabel}
          </Button>
          <Button type="submit">{confirmLabel}</Button>
        </div>
      </form>
    </Dialog>
  );
}
