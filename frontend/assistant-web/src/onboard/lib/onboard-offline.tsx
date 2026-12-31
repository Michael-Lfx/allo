import { useCallback, useMemo, useRef, useState, type ReactNode } from "react";
import { Bot } from "@flowy/design-system";

export const AUTH_QUERY_KEY = ["auth", "bootstrap"] as const;

export function useAuthStateSnapshot(): {
  bootstrap: { phase?: string } | null;
} {
  return { bootstrap: null };
}

export function RomeLogo({ className, ...props }: { className?: string; "aria-hidden"?: boolean }) {
  return <Bot className={className} {...props} />;
}

export async function offlineOnboardRequest(_path: string, _init?: RequestInit): Promise<Response> {
  return new Response(JSON.stringify({ error: "Account onboarding unavailable offline" }), {
    status: 501,
    headers: { "Content-Type": "application/json" },
  });
}

// ── Lightweight zod-free validator for B1 compliance ─────────────────────────
type StringRule = (value: string) => string | null;

class StringValidator {
  private doTrim = false;
  private rules: StringRule[] = [];

  trim(): this {
    this.doTrim = true;
    return this;
  }

  min(length: number, message: string): this {
    this.rules.push((v) => (v.length < length ? message : null));
    return this;
  }

  validate(raw: string): string[] {
    const val = this.doTrim ? raw.trim() : raw;
    const errors: string[] = [];
    for (const rule of this.rules) {
      const err = rule(val);
      if (err) errors.push(err);
    }
    return errors;
  }
}

class ObjectValidator<S extends Record<string, StringValidator>> {
  constructor(private shape: S) {}

  validate(values: Record<string, string>): Record<string, string[]> {
    const result: Record<string, string[]> = {};
    for (const [key, validator] of Object.entries(this.shape)) {
      result[key] = validator.validate(values[key] ?? "");
    }
    return result;
  }
}

export const z = {
  string: () => new StringValidator(),
  object: <S extends Record<string, StringValidator>>(shape: S) => new ObjectValidator(shape),
};

// ── Lightweight form adapter matching @tanstack/react-form surface ───────────
interface FieldRenderApi {
  name: string;
  state: {
    value: string;
    meta: {
      isTouched: boolean;
      errors: Array<{ message: string }>;
    };
  };
  handleChange: (value: string) => void;
  handleBlur: () => void;
}

export function useForm<T extends Record<string, string>>(options: {
  defaultValues: T;
  validators?: {
    onChange?: ObjectValidator<Record<string, StringValidator>>;
    onSubmit?: ObjectValidator<Record<string, StringValidator>>;
  };
  onSubmit: (ctx: { value: T }) => Promise<void> | void;
}) {
  const [values, setValues] = useState<T>(options.defaultValues);
  const [touched, setTouched] = useState<Record<string, boolean>>({});
  const [isSubmitting, setIsSubmitting] = useState(false);
  const optionsRef = useRef(options);
  optionsRef.current = options;

  const errorsByField = useMemo(() => {
    const validator = optionsRef.current.validators?.onChange ?? optionsRef.current.validators?.onSubmit;
    if (!validator) return {} as Record<string, Array<{ message: string }>>;
    const raw = validator.validate(values);
    const mapped: Record<string, Array<{ message: string }>> = {};
    for (const [k, list] of Object.entries(raw)) {
      mapped[k] = list.map((message) => ({ message }));
    }
    return mapped;
  }, [values]);

  const handleSubmit = useCallback(async () => {
    const allTouched: Record<string, boolean> = {};
    for (const key of Object.keys(values)) allTouched[key] = true;
    setTouched(allTouched);
    const validator = optionsRef.current.validators?.onSubmit;
    if (validator) {
      const checked = validator.validate(values);
      if (Object.values(checked).some((list) => list.length > 0)) return;
    }
    setIsSubmitting(true);
    try {
      await optionsRef.current.onSubmit({ value: values });
    } finally {
      setIsSubmitting(false);
    }
  }, [values]);

  function Field({
    name,
    children,
  }: {
    name: keyof T & string;
    children: (field: FieldRenderApi) => ReactNode;
  }) {
    return (
      <>
        {children({
          name,
          state: {
            value: values[name] ?? "",
            meta: {
              isTouched: Boolean(touched[name]),
              errors: errorsByField[name] ?? [],
            },
          },
          handleChange: (next) => {
            setValues((prev) => ({ ...prev, [name]: next }));
            setTouched((prev) => ({ ...prev, [name]: true }));
          },
          handleBlur: () => {
            setTouched((prev) => ({ ...prev, [name]: true }));
          },
        })}
      </>
    );
  }

  function Subscribe<S>({
    selector,
    children,
  }: {
    selector: (state: { isSubmitting: boolean }) => S;
    children: (selected: S) => ReactNode;
  }) {
    return <>{children(selector({ isSubmitting }))}</>;
  }

  return { Field, Subscribe, handleSubmit };
}
