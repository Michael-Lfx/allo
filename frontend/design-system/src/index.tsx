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
export {
  AlertTriangle, AlignLeft, AppWindow, Archive, ArchiveRestore, ArrowDownToLine,
  ArrowLeftRight, ArrowUpFromLine, ArrowUpRight, Ban, BellRing, Bot,
  Box, Brain, CalendarClock, ChevronUp, ChevronsUpDown, Chrome,
  CircleDot, CircleDotDashed, Cloud, Coins, CreditCard, Download,
  ExternalLink, Eye, EyeOff, FileDiff, FileOutput, FilePlus,
  FileQuestion, FileX, Filter, Fingerprint, FolderGit2, FolderInput,
  FolderKanban, FolderPlus, FolderUp, Gauge, GitBranch, GitCommitHorizontal,
  GitFork, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, Globe,
  Hash, History, KeyRound, Keyboard, Laptop, Layers3,
  LayoutDashboard, Library, Link2, Link2Off, ListFilter, ListTree,
  Loader2, LoaderCircle, LogIn, Maximize2, MessageCirclePlus, MessageCircleWarning,
  MessageSquarePlus, MessagesSquare, Mic, Minimize2, Minus, MonitorDown,
  MoreHorizontal, Newspaper, NotebookPen, Pause, Pencil, Phone,
  PinOff, Play, Plus, Power, Radio, RefreshCw,
  RotateCcw, SendHorizontal, Share2, Sheet as SheetIcon, Square, SquareActivity,
  SquareMousePointer, Star, Store, ThumbsDown, ThumbsUp, Trash2,
  Undo2, Unplug, Upload, User, Users, WalletCards,
  Workflow, Zap, ZoomIn, ZoomOut,
} from "lucide-react";
export {
  ActivityLogIcon, ArchiveIcon, CalendarIcon, ChevronDownIcon, ChevronRightIcon, Cross2Icon,
  DashboardIcon, DownloadIcon, EnterIcon, PlayIcon, TriangleRightIcon,
} from "@radix-ui/react-icons";

import {isValidElement,useState,type ReactElement,type ImgHTMLAttributes} from "react";

type LightboxContent = {
  img: ReactElement<ImgHTMLAttributes<HTMLImageElement>> | null;
  modalState: "LOADING"|"LOADED"|"UNLOADING"|"UNLOADED";
  onUnzoom: (event?:Event)=>void;
};
export type ControlledProps = {
  children: ReactNode;
  isZoomed: boolean;
  onZoomChange: (open:boolean)=>void;
  ZoomContent?: (props:LightboxContent)=>ReactNode;
  zoomImg?: {src:string;alt?:string};
  zoomMargin?: number;
  classDialog?: string;
  a11yNameButtonZoom?: string;
  a11yNameButtonUnzoom?: string;
};

export function ControlledZoom({
  children,isZoomed,onZoomChange,ZoomContent,zoomImg,zoomMargin=16,classDialog,
  a11yNameButtonZoom,a11yNameButtonUnzoom,
}:ControlledProps) {
  if (!isValidElement<ImgHTMLAttributes<HTMLImageElement>>(children) || children.type!=="img") return null;
  const {src,alt}=zoomImg??children.props;
  const local=(url?:string)=>!!url && /^(?:blob:[^\s]+|data:image\/(?:png|jpeg|gif|webp|avif);base64,[A-Za-z0-9+/]+={0,2})$/i.test(url);
  if (!local(src) || !local(children.props.src) || children.props.srcSet) return null;
  const img=<img data-rmiz-modal-img="" src={src} alt={alt??""}
    style={{position:"absolute",inset:0,margin:"auto",objectFit:"contain",
      width:"auto",height:"auto",maxWidth:"calc(100% - "+2*zoomMargin+"px)",maxHeight:"calc(100% - "+2*zoomMargin+"px)"}}/>;
  return <Dialog.Root open={isZoomed} onOpenChange={onZoomChange}>
    <Dialog.Trigger data-rmiz-btn-zoom="" type="button" aria-label={a11yNameButtonZoom??alt}
      className="block max-w-full cursor-zoom-in rounded-8 focus-visible:ring-2 focus-visible:ring-ring">{children}</Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-[100] bg-black/80"/>
      <Dialog.Content aria-describedby={undefined} className={"fixed inset-0 z-[101] outline-none "+(classDialog??"")}>
        <Dialog.Title className="sr-only">{alt||a11yNameButtonZoom}</Dialog.Title>
        {ZoomContent ? <ZoomContent img={img} modalState="LOADED" onUnzoom={()=>onZoomChange(false)}/> :
          <>{img}<Dialog.Close type="button" className="absolute right-4 top-4 size-10 rounded-full bg-surface text-foreground"
            aria-label={a11yNameButtonUnzoom??"Close"}>×</Dialog.Close></>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

export function Zoom(props:Omit<ControlledProps,"isZoomed"|"onZoomChange">) {
  const [open,setOpen]=useState(false);
  return <ControlledZoom {...props} isZoomed={open} onZoomChange={setOpen}/>;
}
export { Tile } from "./components/tile";
export {
  DataTable,
  type DataTableColumn,
  type DataTableProps,
  type DataTableSort,
} from "./components/data-table";
export * from "./components/context-menu";
export { Dialog as DialogPrimitive };
