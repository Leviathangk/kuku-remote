import { useId, type ReactNode } from "react";
import {
  ArrowRight, ChevronDown, ChevronRight, ChevronsUpDown, CircleHelp,
  CircleUserRound, Files, House, Info, Lock, LogOut, Monitor, MonitorCog,
  MonitorUp, Moon, PanelLeftClose, PanelLeftOpen, Pencil, Plus, Puzzle, RefreshCw, Settings2, ShieldCheck, Sun,
  Unplug, Wrench, LoaderCircle,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel,
  DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Separator } from "@/components/ui/separator";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { KukuLogo } from "./Icons";
import type { DesktopSplitHomeProps } from "./DesktopSplitHome";
import { resolveEffectiveAvatar, UserAvatar } from "./UserAvatar";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import { isWebControllerRuntime, remoteApi } from "../api/remote";
import {
  isStorePluginChannel,
  usePluginsSnapshot,
} from "../plugins/pluginRegistry";
import { PluginActionSlot } from "../plugins/PluginActionSlot";
import { PluginSlotMount } from "../plugins/PluginSlotMount";

type T = DesktopSplitHomeProps["t"];
export type WorkPane = "device" | "manager" | "assist" | "toolbox";

export function WorkspaceRail({ model, pane, setPane, userTitle, onJumpToReceive, collapsed = false, children }: {
  model: DesktopSplitHomeProps; pane: WorkPane; setPane: (next: WorkPane) => void;
  userTitle: string; onJumpToReceive?: () => void; collapsed?: boolean; children: ReactNode;
}) {
  const { t, activeSection, onChangeSection, account, privateCloud, localAvatar,
    agentHostStatus, onToggleLocalHosting, onRefreshAgentHostStatus,
    onOpenSettings, onOpenAvatarPicker, onSignOut, onOpenAuthModal, onOpenFeedback } = model;
  const showRailHostBar =
    !isWebControllerRuntime() && (Boolean(agentHostStatus?.supported) || agentHostStatus === null);
  const hostBarLabel =
    agentHostStatus === null
      ? t("desk.railHostLoading")
      : agentHostStatus.listening
      ? t("desk.railHostOn")
      : t("desk.railHostOff");
  const cloudEnabled = CLOUD_COMPILED_IN && (model.cloudEnabled ?? true);
  const signedIn = Boolean((cloudEnabled && account?.signed_in) || privateCloud?.enabled);
  const temporary = cloudEnabled && account?.signed_in && account.trust_mode === "temporary";
  const pluginSnap = usePluginsSnapshot();
  const enabledPluginCount = Object.values(pluginSnap.plugins).filter(
    (s) => s.installed && s.enabled && !s.quarantined
  ).length;
  const isStoreChannel = isStorePluginChannel();
  const current = activeSection === "devices" ? pane :
    // The terminal belongs to a device: its sidebar device cell is highlighted instead of a rail link.
    activeSection === "terminal" ? null : activeSection;
  const coreLinksBeforePlugins = [
    ["device", House, t("bento.navHome")],
    ["assist", MonitorUp, t("bento.navRemoteConnect")],
    ["manager", MonitorCog, t("bento.navDeviceMgr")],
  ] as const;
  const coreLinksAfterPlugins = [
    ["toolbox", Wrench, t("bento.navToolbox")],
    ["plugins", Puzzle, isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")],
  ] as const;
  const identity = <>
    {signedIn ? <UserAvatar avatar={resolveEffectiveAvatar(account, localAvatar)}
      seed={account?.email || account?.device_id || userTitle} size={28}
      signedIn online={Boolean(account?.cloud_online || privateCloud?.enabled)} /> :
      <CircleUserRound className="size-5 shrink-0 text-muted-foreground" />}
    <span className="min-w-0 flex-1 truncate text-left">{userTitle}</span>
    {temporary && <Badge variant="secondary" className="shrink-0">{t("proHome.tempLoginBadge")}</Badge>}
    {signedIn ? <ChevronsUpDown className="size-4 shrink-0 text-muted-foreground" /> : <ChevronRight className="size-4 shrink-0 text-muted-foreground" />}
  </>;
  return <aside className="ku-rail" aria-hidden={collapsed || undefined} inert={collapsed || undefined}>
    <div className="ku-brand" data-tauri-drag-region>
      <KukuLogo size={29} />
      <span data-tauri-drag-region>{t("app.brand")}</span>
    </div>
    <div className="ku-rail-scroll kr-scroll">
      <nav aria-label={t("desk.navigation")} className="flex min-w-0 flex-col gap-0.5 px-3 py-3">
        {coreLinksBeforePlugins.map(([id, Icon, label]) =>
          <Button type="button" key={id} variant="ghost" data-page={id}
            className="ku-nav-action" aria-current={current === id ? "page" : undefined}
            onClick={() => {
              onChangeSection("devices");
              setPane(id);
            }}>
            <Icon className="size-[17px]" /><span className="min-w-0 flex-1 truncate text-left">{label}</span>
          </Button>
        )}
        <Button
          type="button"
          variant="ghost"
          data-page="transfer"
          className="ku-nav-action"
          aria-current={activeSection === "transfer" ? "page" : undefined}
          onClick={() => onChangeSection(activeSection === "transfer" ? "devices" : "transfer")}
        >
          <Files className="size-[17px]" />
          <span className="min-w-0 flex-1 truncate text-left">{t("proHome.toolbarTransfer")}</span>
        </Button>
        <PluginActionSlot
          slot="nav.workspace.rail"
          variant="rail"
          ctx={{
            t,
            activeSection,
            wallCount: model.wallCount,
            onOpenWorkspaceSection: (section) =>
              onChangeSection(activeSection === section ? "devices" : section),
          }}
        />
        {coreLinksAfterPlugins.map(([id, Icon, label]) =>
          <Button type="button" key={id} variant="ghost" data-page={id}
            className="ku-nav-action" aria-current={current === id ? "page" : undefined}
            onClick={() => {
              if (id === "plugins") {
                onChangeSection(activeSection === id ? "devices" : id);
              } else {
                onChangeSection("devices");
                setPane(id);
              }
            }}>
            <Icon className="size-[17px]" /><span className="min-w-0 flex-1 truncate text-left">{label}</span>
            {id === "plugins" && enabledPluginCount > 0 && <Badge variant="secondary" className="ml-auto shrink-0">{enabledPluginCount}</Badge>}
          </Button>
        )}
        <PluginSlotMount
          slotId="nav.workspace"
          variant="rail"
          t={t}
          platform={isWebControllerRuntime() ? "web" : "desktop"}
        />
      </nav>
      {children}
    </div>
    <div className="ku-rail-footer flex min-w-0 flex-none flex-col gap-1 px-3 pb-3 pt-2">
      {showRailHostBar && (
        <div className="flex min-w-0 items-center gap-1.5 rounded-lg border border-border/70 bg-muted/40 px-2 py-1.5">
          <button
            type="button"
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-xs font-medium text-foreground transition-opacity hover:opacity-80"
            title={hostBarLabel}
            onClick={() => onJumpToReceive?.()}
          >
            <span
              className={cn(
                "size-1.5 shrink-0 rounded-full",
                agentHostStatus?.listening ? "ku-live-dot bg-emerald-500" : "bg-muted-foreground"
              )}
              aria-hidden="true"
            />
            <span className="min-w-0 truncate">{hostBarLabel}</span>
          </button>
          {agentHostStatus === null ? (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="h-6 shrink-0 px-2 text-[11px]"
              onClick={() => onRefreshAgentHostStatus?.()}
            >
              {t("desk.railHostRetry")}
            </Button>
          ) : (
            <Button
              type="button"
              variant={agentHostStatus.listening ? "outline" : "default"}
              size="xs"
              className="h-6 shrink-0 px-2 text-[11px]"
              onClick={() => onToggleLocalHosting(!agentHostStatus.listening)}
            >
              {agentHostStatus.listening
                ? t("desk.railHostToggleOff")
                : t("desk.railHostToggleOn")}
            </Button>
          )}
        </div>
      )}
      <Button type="button" variant="ghost" data-page="settings" className="ku-nav-action"
        aria-current={activeSection === "settings" ? "page" : undefined}
        onClick={() => onOpenSettings(undefined, {toggleIfActive:true})}>
        <Settings2 className="size-[17px]" /><span className="min-w-0 flex-1 truncate text-left">{t("desk.settings")}</span>
      </Button>
      <Separator className="my-1" />
      {signedIn ? <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button type="button" variant="ghost" className="ku-rail-account h-11 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5">{identity}</Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" side="top" className="w-60">
          <DropdownMenuLabel className="truncate">{userTitle}</DropdownMenuLabel>
          {cloudEnabled && account?.signed_in && <p className="flex items-center gap-1.5 px-2 pb-1.5 text-xs text-muted-foreground">
            <ShieldCheck className="size-3.5" />
            {temporary ? t("kuku.trustBadgeTemp", { mins: account.temp_idle_timeout_mins ?? 30 }) : t("kuku.trustBadgeTrusted")}
          </p>}
          <DropdownMenuSeparator />
          {onOpenAvatarPicker && <DropdownMenuItem onSelect={onOpenAvatarPicker}><Pencil />{t("avatar.editEntryBtn")}</DropdownMenuItem>}
          {model.appLockEnabled && model.onLockNow ? (
            <DropdownMenuItem onSelect={model.onLockNow}><Lock />{t("kuku.appLockNowBtn")}</DropdownMenuItem>
          ) : model.onOpenAppLockSetup ? (
            <DropdownMenuItem onSelect={model.onOpenAppLockSetup}><Lock />{t("kuku.appLockSetupBtn")}</DropdownMenuItem>
          ) : null}
          <DropdownMenuItem onSelect={onOpenFeedback}><CircleHelp />{t("proHome.footerHelp")}</DropdownMenuItem>
          {privateCloud?.enabled && <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              onSelect={() => {
                void remoteApi
                  .clearPrivateCloudConfig()
                  .then((next) => {
                    window.dispatchEvent(
                      new CustomEvent("kuku-private-cloud-updated", {
                        detail: { status: next, switchedOfficial: true },
                      })
                    );
                  })
                  .catch((err) => {
                    window.dispatchEvent(
                      new CustomEvent("kuku-private-cloud-updated", {
                        detail: { error: String(err) },
                      })
                    );
                  });
              }}
            >
              <Unplug />{t("hosts.selfHostedDisconnectOfficialBtn")}
            </DropdownMenuItem>
          </>}
          {cloudEnabled && account?.signed_in && onSignOut && <>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onSelect={onSignOut}><LogOut />{t("app.signOutBtn")}</DropdownMenuItem>
          </>}
        </DropdownMenuContent>
      </DropdownMenu> : cloudEnabled ? (
        <Button type="button" variant="ghost" className="ku-rail-account h-10 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5" onClick={() => onOpenAuthModal("qr")}>{identity}</Button>
      ) : (
        <Button type="button" variant="ghost" className="ku-rail-account h-10 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5" onClick={() => onOpenSettings("private_net")}>{identity}</Button>
      )}
    </div>
  </aside>;
}

export function WorkspaceHeader({ model, pane, showAdd, showRefresh, railCollapsed = false, onToggleRail }: {
  model: DesktopSplitHomeProps; pane: WorkPane; showAdd: boolean; showRefresh: boolean;
  railCollapsed?: boolean; onToggleRail?: () => void;
}) {
  const { t, activeSection, onOpenFeedback, theme,
    onToggleTheme, onOpenAddModal, onRefreshSync, scanning } = model;
  const cloudEnabled = CLOUD_COMPILED_IN && (model.cloudEnabled ?? true);
  const isStoreChannel = isStorePluginChannel();
  const title = { devices: {device:t("bento.navHome"),manager:t("bento.navDeviceMgr"),
    assist:t("bento.navRemoteConnect"),toolbox:t("bento.navToolbox")}[pane],
    assist:t("bento.navRemoteConnect"), wall:t("proHome.toolbarWall"), stage:t("bento.navRemoteConnect"),
    transfer:t("proHome.toolbarTransfer"), apps:t("mobile.tabApps"), settings:t("desk.settings"),
    plugins:isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle"), terminal:t("desk.terminal"),
  }[activeSection];
  return <header className="ku-topbar" data-tauri-drag-region>
    {onToggleRail && (
      <IconAction
        title={railCollapsed ? t("desk.showSidebarBtn") : t("desk.hideSidebarBtn")}
        onClick={onToggleRail}
        ariaExpanded={!railCollapsed}
        className="mr-1.5"
      >
        {railCollapsed ? <PanelLeftOpen /> : <PanelLeftClose />}
      </IconAction>
    )}
    <h1 className="truncate" data-tauri-drag-region>{title}</h1>
    <div className="h-full flex-1" data-tauri-drag-region />
    {showAdd && <Button type="button" variant="outline" size="sm" className="mr-1.5" onClick={onOpenAddModal}><Plus />{t("mobile.addDeviceBtn")}</Button>}
    {showRefresh && <IconAction title={t("proHome.toolbarRefresh")} onClick={onRefreshSync} disabled={scanning}><RefreshCw className={cn(scanning && "animate-spin")} /></IconAction>}
    {(showAdd || showRefresh) && <Separator orientation="vertical" className="mx-2.5 data-vertical:self-center data-[orientation=vertical]:h-4" />}
    {model.appLockEnabled && model.onLockNow && (
      <IconAction
        title={t("kuku.appLockTopbarTooltip")}
        onClick={model.onLockNow}
      >
        <Lock />
      </IconAction>
    )}
    <IconAction
      title={theme === "dark" ? t("app.themeLight") : t("app.themeDark")}
      onClick={onToggleTheme}
    >
      <span key={theme} className="ku-theme-icon-pop inline-flex items-center justify-center">
        {theme === "dark" ? <Sun /> : <Moon />}
      </span>
    </IconAction>
    {cloudEnabled ? model.announcementsButton : null}
    <IconAction title={t("proHome.toolbarHelp")} onClick={onOpenFeedback}><CircleHelp /></IconAction>
  </header>;
}

export function IconAction({title, children, onClick, disabled, ariaExpanded, className}:{
  title:string; children:ReactNode; onClick:()=>void; disabled?:boolean; ariaExpanded?:boolean; className?:string;
}){
  return <Tooltip>
    <TooltipTrigger asChild>
      <Button type="button" size="icon-sm" className={cn("relative", className)} variant="ghost" aria-label={title} aria-expanded={ariaExpanded} onClick={onClick} disabled={disabled}>{children}</Button>
    </TooltipTrigger>
    <TooltipContent>{title}</TooltipContent>
  </Tooltip>;
}

export function HostForm({t, peerId, changeId, code, changeCode, busy, connect}:{
  t:T; peerId:string; changeId:(v:string)=>void; code:string; changeCode:(v:string)=>void;
  busy:boolean; connect:DesktopSplitHomeProps["onConnectAssistInput"];
}) {
  const uid = useId();
  return <form className="ku-host-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && peerId.trim()) connect(peerId.trim(), code.trim());
  }}>
    <div className="grid gap-2">
      <div className="flex items-center justify-between">
        <Label htmlFor={uid+"-device"}>{t("desk.peerId")}</Label>
        <Popover>
          <PopoverTrigger asChild><Button type="button" variant="link" size="xs" className="h-auto px-0 text-muted-foreground">
            <Info className="size-3.5"/>{t("desk.where")}
          </Button></PopoverTrigger>
          <PopoverContent className="w-72 text-sm" align="end">{t("desk.whereHelp")}</PopoverContent>
        </Popover>
      </div>
      <div className="relative">
        <Monitor className="pointer-events-none absolute top-1/2 left-3.5 size-[17px] -translate-y-1/2 text-muted-foreground"/>
        <Input id={uid+"-device"} value={peerId} autoComplete="off" spellCheck={false} autoCapitalize="none"
          className="h-11 pl-10" onChange={e=>changeId(e.target.value)} placeholder={t("desk.peerHint")} />
      </div>
    </div>
    <div className="grid gap-2">
      <Label htmlFor={uid+"-code"}>{t("desk.password")}<span className="font-normal text-muted-foreground">{t("desk.ifSet")}</span></Label>
      <Input id={uid+"-code"} type="password" autoComplete="off" value={code} className="h-11 px-3.5"
        onChange={e=>changeCode(e.target.value)} placeholder={t("desk.codeHint")} />
    </div>
    <Button type="submit" size="lg" className="mt-1 h-11 w-full disabled:opacity-65" disabled={busy || !peerId.trim()}>
      {busy ? <LoaderCircle className="animate-spin"/> : null}
      {busy ? t("desk.connecting") : t("proHome.assistConnectBtn")}
      {!busy && <ArrowRight className="ml-1" />}
    </Button>
  </form>;
}

export function FirstConnection({t, form, login, receive}:{
  t:T; form:ReactNode; login?:()=>void; receive:()=>void;
}) {
  return <section className="ku-first">
    <div className="ku-pairing">
      <PairingArt />
      <h2>{t("desk.start")}</h2>
      {form}
      <div className="mt-4 flex w-full items-center justify-center gap-2">
        {login && <><Button type="button" variant="link" size="sm" className="font-normal text-muted-foreground" onClick={login}>{t("desk.sync")}</Button>
          <Separator orientation="vertical" className="data-vertical:self-center data-[orientation=vertical]:h-3.5" /></>}
        <Button type="button" variant="link" size="sm" className="font-normal text-muted-foreground" onClick={receive}>
          {t("desk.receive")}<ChevronDown className="size-3.5 -rotate-90" />
        </Button>
      </div>
    </div>
  </section>;
}

function PairingArt(){
  return <svg aria-hidden="true" viewBox="0 0 224 100" width="188" height="84" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round">
    <path d="M41 65 H17 Q10 65 10 58 V14 Q10 7 17 7 H95 Q102 7 102 14 V32" fill="var(--muted)" />
    <rect x="10" y="7" width="92" height="58" rx="6" fill="var(--card)"/>
    <path d="M48 65 L45 76 H67 L64 65 M36 77 H76" fill="var(--muted)" />
    <path d="M17 14 H95 V56 H17Z" fill="var(--muted)" stroke="none"/>
    <path d="M33 24 L35 43 L40 37 L46 46 L50 43 L44 34 L52 32 Z" fill="currentColor"/>
    <path d="M75 38 H113 Q120 38 120 45 V58 Q120 65 127 65 H150" strokeDasharray="3 4" />
    <path d="M143 87 L148 39 Q149 35 154 35 H207 Q213 35 212 40 L207 87 Z" fill="var(--card)" />
    <path d="M143 87 L148 39 Q149 35 154 35 H207 Q213 35 212 40 L207 87 L143 87Z" fill="var(--card)" />
    <path d="M153 41 H206 L201 81 H149Z" fill="var(--muted)" stroke="none"/>
    <path d="M117 87 H207 Q206 94 198 94 H129 Q120 94 117 87Z" fill="var(--card)"/>
    <path d="M172 51 L174 70 L179 64 L185 73 L189 70 L183 61 L191 59 Z" fill="var(--foreground)"/>
    <circle cx="75" cy="38" r="3" fill="var(--foreground)" />
    <circle cx="145" cy="65" r="3" fill="var(--foreground)" />
  </svg>;
}
