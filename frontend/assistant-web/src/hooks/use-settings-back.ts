import {
  createContext,
  type Dispatch,
  type SetStateAction,
  useContext,
  useLayoutEffect,
  useRef,
} from "react";

export interface SettingsBackStep {
  back: () => void;
  label?: string;
}

export const SettingsBackContext = createContext<Dispatch<
  SetStateAction<SettingsBackStep[]>
> | null>(null);

export function useSettingsBack(back: () => void, label?: string): void {
  const setSteps = useContext(SettingsBackContext);
  const latest = useRef(back);
  latest.current = back;
  useLayoutEffect(() => {
    if (!setSteps) return;
    const step: SettingsBackStep = { back: () => latest.current(), label };
    setSteps((prev) => [...prev, step]);
    return () => {
      setSteps((prev) => prev.filter((item) => item !== step));
    };
  }, [setSteps, label]);
}
