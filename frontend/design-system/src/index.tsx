import * as Dialog from "@radix-ui/react-dialog";
import type { ReactNode } from "react";
export { BrainCircuit, FolderOpen, Package, Cpu, MicOff, Reply, Pin, Folder, ListChecks, Moon, Sun, Check, Copy, Ellipsis } from "lucide-react";
import { Button } from "./components/button";
export * from "./components/index";
export { Calendar } from "./components/calendar";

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

export { InputOTP, InputOTPGroup, InputOTPSlot, REGEXP_ONLY_DIGITS } from "./components/input-otp";
export { BookOpen, ChartColumn, MessageCircle, Settings, LogOut, ArrowRight, Mail, ChevronLeft } from "lucide-react";
export { ArrowUp, Paperclip, FileText, File, FileCode, FileSpreadsheet, FileArchive, FileImage, FileJson, FileVideo, FileAudio } from "lucide-react";
export { Menu, ChevronsLeft, ChevronsRight, PanelLeftClose, PanelLeftOpen, Palette, Monitor,
  Languages, UserRound, Search, X } from "lucide-react";
export { Kbd } from "./components/kbd";
export { Command, CommandInput, CommandList, CommandItem, CommandEmpty, CommandGroup, stopEnterPropagation } from "./components/command";
export {
  AlertCircle, ArrowDown, ArrowLeft, ChevronDown, ChevronRight, Circle, CircleAlert,
  CircleCheck, CircleHelp, CirclePause, CircleSlash, CircleStop, CircleX, Clock,
  FileCode2, Info, LayoutGrid, List as ListIcon, ListTodo, Lock, MessageSquare, PanelRightClose,
  PanelRightOpen, SearchX, TriangleAlert, type LucideIcon,
} from "lucide-react";
export { HamburgerMenuIcon, ChatBubbleIcon, Pencil2Icon, GearIcon } from "@radix-ui/react-icons";
export { toast } from "sonner";
export { Toaster } from "./components/sonner";
export { PageTitle } from "./components/page";
