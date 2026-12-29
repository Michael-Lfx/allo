import * as Dialog from "@radix-ui/react-dialog";
import type { ReactNode } from "react";
export { Moon, Sun } from "lucide-react";
import { Button } from "./rome/button";
export { Button };

type InfoDialogProps = {
  title: string;
  description: string;
  closeLabel: string;
  children: ReactNode;
};

export function InfoDialog({ title, description, closeLabel, children }: InfoDialogProps) {
  return (
    <Dialog.Root>
      <Dialog.Trigger asChild><Button variant="outline">{title}</Button></Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="flowy-overlay" />
        <Dialog.Content className="flowy-dialog">
          <Dialog.Title>{title}</Dialog.Title>
          <Dialog.Description>{description}</Dialog.Description>
          {children}
          <Dialog.Close asChild><Button className="mt-6 ml-auto flex">{closeLabel}</Button></Dialog.Close>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

export { Input } from "./rome/input";
export { InputOTP, InputOTPGroup, InputOTPSlot, REGEXP_ONLY_DIGITS } from "./rome/input-otp";
export { Dialog, DialogTitle, DialogDescription } from "./rome/dialog";
export { TimestampProvider } from "./rome/timestamp";
export { UiScaleProvider, type UiScalePreference } from "./rome/ui-scale";
export { BookOpen, ChartColumn, MessageCircle, Settings, LogOut, ArrowRight, Mail, ChevronLeft } from "lucide-react";
export { shouldSubmitOnEnter } from "./rome/keyboard-submit";
export { ArrowUp } from "lucide-react";
