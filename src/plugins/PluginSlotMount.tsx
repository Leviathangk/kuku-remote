import {
  Activity,
  Bell,
  Bot,
  Camera,
  ChevronRight,
  Clipboard,
  Clock,
  Compass,
  Cpu,
  Database,
  Download,
  Eye,
  FileText,
  Flame,
  Folder,
  FolderSync,
  Gamepad2,
  Globe,
  Heart,
  Keyboard,
  Layers,
  Lock,
  Mic,
  Monitor,
  MoreHorizontal,
  Network,
  Palette,
  Power,
  Puzzle,
  RotateCcw,
  Scissors,
  Search,
  Shield,
  SlidersHorizontal,
  Sparkles,
  Star,
  Terminal,
  Upload,
  Wrench,
  Zap,
  type LucideIcon,
} from "lucide-react";
import { useMemo } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemGroup,
  ItemMedia,
  ItemTitle,
} from "@/components/ui/item";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { KrSelect } from "../components/KrSelect";
import { useI18n } from "../i18n";
import { resolvePluginLocalizedText } from "./pluginI18n";
import {
  PluginIframeSandbox,
  type PluginIframeSandboxHostContext,
} from "./PluginIframeSandbox";
import { pluginRegistry, usePluginsSnapshot } from "./pluginRegistry";
import { dispatchPluginSlotAction, usePluginSlotStates } from "./pluginRuntimeBus";
import { PluginSlotErrorBoundary } from "./PluginSlotHost";
import type {
  InstalledCustomPluginManifest,
  PluginSlotDynamicState,
  PluginSlotId,
  PluginSlotManifestEntry,
} from "./pluginTypes";

const ICON_MAP: Record<string, LucideIcon> = {
  puzzle: Puzzle,
  sparkles: Sparkles,
  bot: Bot,
  "folder-sync": FolderSync,
  folder: Folder,
  terminal: Terminal,
  network: Network,
  globe: Globe,
  palette: Palette,
  keyboard: Keyboard,
  gamepad: Gamepad2,
  monitor: Monitor,
  mic: Mic,
  power: Power,
  shield: Shield,
  bell: Bell,
  activity: Activity,
  sliders: SlidersHorizontal,
  wrench: Wrench,
  eye: Eye,
  camera: Camera,
  scissors: Scissors,
  clipboard: Clipboard,
  clock: Clock,
  compass: Compass,
  cpu: Cpu,
  database: Database,
  download: Download,
  upload: Upload,
  "file-text": FileText,
  flame: Flame,
  heart: Heart,
  layers: Layers,
  lock: Lock,
  search: Search,
  star: Star,
  zap: Zap,
};

export interface ResolvedSlotItem {
  pluginId: string;
  manifest: InstalledCustomPluginManifest;
  slot: PluginSlotManifestEntry;
  dynamic?: PluginSlotDynamicState;
  label: string;
  shortLabel: string;
  tooltip: string;
  Icon: LucideIcon;
  badgeText: string | null;
  active: boolean;
  disabled: boolean;
  order: number;
  pinPriority: "auto" | "primary" | "overflow";
  permissions: string[];
}

function normalizeHostOs(raw: string | null | undefined): string {
  const s = (raw ?? "").toLowerCase();
  if (s.includes("win")) return "windows";
  if (s.includes("mac") || s.includes("darwin")) return "macos";
  if (s.includes("linux")) return "linux";
  if (s.includes("ios") || s.includes("iphone") || s.includes("ipad")) return "ios";
  if (s.includes("harmony") || s.includes("ohos")) return "harmony";
  if (s.includes("android")) return "android";
  return "";
}

function matchesWhenClause(
  slot: PluginSlotManifestEntry,
  ctx: {
    connected?: boolean;
    platform?: "desktop" | "mobile" | "web";
    hostOs?: string | null;
  }
): boolean {
  const when = slot.ui?.when;
  if (!when) return true;
  if (when.session === "connected" && !ctx.connected) return false;
  if (when.session === "disconnected" && ctx.connected) return false;
  if (when.platforms && when.platforms.length > 0 && ctx.platform) {
    if (!when.platforms.includes(ctx.platform)) return false;
  }
  if (when.host_os && when.host_os.length > 0) {
    const normOs = normalizeHostOs(ctx.hostOs);
    if (!normOs || !when.host_os.includes(normOs as (typeof when.host_os)[number])) {
      return false;
    }
  }
  return true;
}

export interface PluginSlotMountProps {
  slotId: PluginSlotId;
  variant: "stage-bar" | "stage-grid" | "device-action" | "rail" | "toolbox" | "settings";
  t: (key: string, params?: Record<string, string | number>) => string;
  locale?: string;
  platform?: "desktop" | "mobile" | "web";
  connected?: boolean;
  deviceId?: string | null;
  hostId?: string | null;
  hostOs?: string | null;
  hostContext?: PluginIframeSandboxHostContext;
  onAfterAction?: () => void;
}

function PluginSlotMountInner({
  slotId,
  variant,
  t,
  locale,
  platform = "desktop",
  connected = false,
  deviceId,
  hostId,
  hostOs,
  hostContext,
  onAfterAction,
}: PluginSlotMountProps) {
  const snapshot = usePluginsSnapshot();
  const slotStates = usePluginSlotStates();
  const { language: i18nLocale } = useI18n();
  const activeLocale = locale ?? hostContext?.locale ?? i18nLocale;

  const items = useMemo<ResolvedSlotItem[]>(() => {
    if (
      (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) ||
      !snapshot.customManifests
    ) {
      return [];
    }
    const list: ResolvedSlotItem[] = [];
    for (const [pluginId, st] of Object.entries(snapshot.plugins)) {
      if (!st.installed || !st.enabled || st.quarantined) continue;
      const manifest = snapshot.customManifests[pluginId];
      if (!manifest) continue;
      const slot = manifest.slots.find((s) => s.id === slotId);
      if (!slot) continue;
      if (!matchesWhenClause(slot, { connected, platform, hostOs })) continue;

      const dynamic = slotStates[pluginId]?.[slotId];
      const baseTitle = resolvePluginLocalizedText(manifest.displayName, activeLocale, pluginId, 24);
      const label = resolvePluginLocalizedText(
        dynamic?.label ?? slot.ui?.label ?? manifest.displayName,
        activeLocale,
        baseTitle,
        24
      );
      const shortLabel = resolvePluginLocalizedText(
        dynamic?.label ?? slot.ui?.short_label ?? slot.ui?.label ?? manifest.displayName,
        activeLocale,
        label,
        10
      );
      const tooltip = resolvePluginLocalizedText(
        dynamic?.tooltip ?? slot.ui?.tooltip ?? slot.ui?.label ?? manifest.displayName,
        activeLocale,
        label,
        80
      );
      const Icon = ICON_MAP[slot.ui?.icon ?? ""] ?? Puzzle;
      const rawBadge = dynamic?.badge;
      const badgeText =
        rawBadge === null || rawBadge === undefined || rawBadge === ""
          ? null
          : String(rawBadge);
      const permissions = manifest.permissions.length
        ? manifest.permissions
        : ["storage.local", "ui.settings"];
      list.push({
        pluginId,
        manifest,
        slot,
        dynamic,
        label,
        shortLabel,
        tooltip,
        Icon,
        badgeText,
        active: Boolean(dynamic?.active),
        disabled: Boolean(dynamic?.disabled),
        order: slot.ui?.order ?? 500,
        pinPriority: slot.ui?.pin_priority ?? "auto",
        permissions,
      });
    }
    list.sort((a, b) => a.order - b.order || a.pluginId.localeCompare(b.pluginId));
    return list;
  }, [snapshot, slotStates, slotId, connected, platform, hostOs, activeLocale]);

  if (items.length === 0) return null;

  const fireItem = (item: ResolvedSlotItem) => {
    if (item.disabled) return;
    dispatchPluginSlotAction({
      pluginId: item.pluginId,
      slot: item.slot,
      title: item.label,
      permissions: item.permissions,
      deviceId,
      hostId,
      hostOs,
    });
    onAfterAction?.();
  };

  if (variant === "stage-bar") {
    const pinned: ResolvedSlotItem[] = [];
    const overflow: ResolvedSlotItem[] = [];
    for (const item of items) {
      if (item.pinPriority !== "overflow" && pinned.length < 3) {
        pinned.push(item);
      } else {
        overflow.push(item);
      }
    }
    return (
      <>
        {pinned.map((item) => {
          const Icon = item.Icon;
          return (
            <Button
              key={`${item.pluginId}:${slotId}`}
              variant="ghost"
              size="xs"
              type="button"
              disabled={item.disabled}
              data-plugin-slot={`${item.pluginId}:${slotId}`}
              className={`kr-pro-badge-pill kr-pro-compact-hide${item.active ? " accent" : ""}`}
              title={item.tooltip}
              aria-label={item.tooltip}
              onClick={() => fireItem(item)}
            >
              <Icon className="size-3.5 shrink-0" />
              <span className="max-w-[84px] truncate">{item.shortLabel}</span>
              {item.badgeText && (
                <span className="rounded-full bg-primary/15 px-1.5 text-[10px] font-semibold leading-[15px] text-primary">
                  {item.badgeText}
                </span>
              )}
            </Button>
          );
        })}
        {overflow.length > 0 && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon-xs"
                type="button"
                title={t("plugins.moreSlotTools")}
                aria-label={t("plugins.moreSlotTools")}
              >
                <MoreHorizontal className="size-3.5" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-44">
              {overflow.map((item) => {
                const Icon = item.Icon;
                return (
                  <DropdownMenuItem
                    key={`${item.pluginId}:${slotId}`}
                    disabled={item.disabled}
                    onClick={() => fireItem(item)}
                  >
                    <Icon className="mr-2 size-3.5 shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{item.label}</span>
                    {item.badgeText && (
                      <Badge variant="secondary" className="ml-2 shrink-0 text-[10px]">
                        {item.badgeText}
                      </Badge>
                    )}
                  </DropdownMenuItem>
                );
              })}
            </DropdownMenuContent>
          </DropdownMenu>
        )}
      </>
    );
  }

  if (variant === "stage-grid") {
    return (
      <>
        {items.map((item) => {
          const Icon = item.Icon;
          return (
            <Button
              key={`${item.pluginId}:${slotId}`}
              variant="outline"
              size="xs"
              type="button"
              disabled={item.disabled}
              title={item.tooltip}
              aria-label={item.tooltip}
              className={`kr-pro-chip-btn${item.active ? " active" : ""}`}
              onClick={() => fireItem(item)}
            >
              <Icon className="mr-1 size-3 shrink-0" />
              <span className="truncate">{item.shortLabel}</span>
              {item.badgeText ? ` (${item.badgeText})` : ""}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "device-action") {
    const pinned: ResolvedSlotItem[] = [];
    const overflow: ResolvedSlotItem[] = [];
    for (const item of items) {
      if (item.pinPriority !== "overflow" && pinned.length < 2) {
        pinned.push(item);
      } else {
        overflow.push(item);
      }
    }
    return (
      <>
        {pinned.map((item) => {
          const Icon = item.Icon;
          return (
            <Button
              key={`${item.pluginId}:${slotId}`}
              variant="ghost"
              disabled={item.disabled}
              title={item.tooltip}
              aria-label={item.tooltip}
              data-plugin-slot={`${item.pluginId}:${slotId}`}
              onClick={() => fireItem(item)}
            >
              <Icon />
              <span className="truncate">{item.label}</span>
              {item.badgeText && <Badge variant="secondary">{item.badgeText}</Badge>}
              <ChevronRight />
            </Button>
          );
        })}
        {overflow.length > 0 && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="ghost">
                <MoreHorizontal />
                <span className="truncate">{t("plugins.moreSlotTools")}</span>
                <ChevronRight />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-44">
              {overflow.map((item) => {
                const Icon = item.Icon;
                return (
                  <DropdownMenuItem
                    key={`${item.pluginId}:${slotId}`}
                    disabled={item.disabled}
                    onClick={() => fireItem(item)}
                  >
                    <Icon className="mr-2 size-3.5 shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{item.label}</span>
                    {item.badgeText && (
                      <Badge variant="secondary" className="ml-2 shrink-0 text-[10px]">
                        {item.badgeText}
                      </Badge>
                    )}
                  </DropdownMenuItem>
                );
              })}
            </DropdownMenuContent>
          </DropdownMenu>
        )}
      </>
    );
  }

  if (variant === "rail") {
    const pinned = items
      .filter((item) => item.pinPriority !== "overflow")
      .slice(0, 2);
    if (pinned.length === 0) return null;
    return (
      <>
        {pinned.map((item) => {
          const Icon = item.Icon;
          return (
            <Button
              type="button"
              key={`${item.pluginId}:${slotId}`}
              variant="ghost"
              disabled={item.disabled}
              className="ku-nav-action"
              title={item.tooltip}
              aria-label={item.tooltip}
              data-plugin-slot={`${item.pluginId}:${slotId}`}
              onClick={() => fireItem(item)}
            >
              <Icon className="size-[17px]" />
              <span className="min-w-0 flex-1 truncate text-left">{item.label}</span>
              {item.badgeText && (
                <Badge variant="secondary" className="ml-auto shrink-0">
                  {item.badgeText}
                </Badge>
              )}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "toolbox") {
    return (
      <section>
        <header className="mb-2 flex items-center justify-between gap-3">
          <h3 className="shrink-0 text-sm font-semibold">{t("plugins.toolboxExtGroup")}</h3>
        </header>
        <ItemGroup className="gap-0 rounded-xl border">
          {items.map((item) => {
            const Icon = item.Icon;
            return (
              <Item key={`${item.pluginId}:${slotId}`} role="listitem" className="ku-tool">
                <ItemMedia className="ku-tool-icon">
                  <Icon className="size-[19px]" />
                </ItemMedia>
                <ItemContent>
                  <ItemTitle>{item.label}</ItemTitle>
                  <ItemDescription className="text-[13px]">{item.tooltip}</ItemDescription>
                </ItemContent>
                <ItemActions>
                  {item.badgeText && <Badge variant="secondary">{item.badgeText}</Badge>}
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={item.disabled}
                    onClick={() => fireItem(item)}
                  >
                    {t("plugins.slotActionOpen")}
                  </Button>
                </ItemActions>
              </Item>
            );
          })}
        </ItemGroup>
      </section>
    );
  }

  // variant === "settings"
  return (
    <>
      {items.map((item) => {
        const desc = resolvePluginLocalizedText(
          item.manifest.description,
          activeLocale,
          item.tooltip,
          240
        );
        const entryPath = item.slot.entry?.trim() || "ui/index.html";
        const customSchema = item.manifest.settingsSchema ?? [];
        const isSchemaAuto = item.slot.mode === "schema_auto" && customSchema.length > 0;
        const schemaValues = isSchemaAuto ? pluginRegistry.getPluginConfig(item.pluginId) : {};
        return (
          <Card
            key={`${item.pluginId}:${slotId}`}
            id={`sec-ext-${item.pluginId}`}
            className="flex flex-col gap-3 p-5 shadow-none"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="flex items-center gap-2">
                  <h3 className="text-sm font-semibold">{item.label}</h3>
                  <Badge variant="outline" className="text-[10px] font-normal">
                    v{item.manifest.version}
                  </Badge>
                </div>
                {desc && <p className="mt-0.5 text-xs text-muted-foreground">{desc}</p>}
              </div>
            </div>
            {isSchemaAuto ? (
              <div className="ku-plugins-schema-list">
                {customSchema.map((field) => {
                  const val = schemaValues[field.key] ?? field.default;
                  const fieldLabel = resolvePluginLocalizedText(
                    field.label,
                    activeLocale,
                    field.key,
                    80
                  );
                  const fieldDesc = field.description
                    ? resolvePluginLocalizedText(field.description, activeLocale, "", 240)
                    : "";
                  const scopeLabel =
                    field.scope === "host"
                      ? t("plugins.scopeHost")
                      : field.scope === "shared"
                        ? t("plugins.scopeShared")
                        : t("plugins.scopeController");
                  return (
                    <div key={field.key} className="ku-plugins-schema-item">
                      <div className="flex items-start justify-between gap-3">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="text-xs font-semibold text-foreground">
                              {fieldLabel}
                            </span>
                            <Badge variant="outline" className="font-normal">
                              {scopeLabel}
                            </Badge>
                            {field.type === "secret" && (
                              <Badge variant="secondary" className="font-normal">
                                <Shield />
                                {t("plugins.secretEncryptedBadge")}
                              </Badge>
                            )}
                          </div>
                          {fieldDesc && (
                            <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
                              {fieldDesc}
                            </p>
                          )}
                        </div>
                        {field.type === "boolean" && (
                          <Switch
                            checked={Boolean(val)}
                            onCheckedChange={(checked) => {
                              pluginRegistry.updatePluginConfig(item.pluginId, {
                                [field.key]: checked,
                              });
                            }}
                          />
                        )}
                      </div>
                      {field.type === "select" && field.options && field.options.length > 0 && (
                        <KrSelect
                          value={String(val)}
                          onChange={(nextVal) => {
                            pluginRegistry.updatePluginConfig(item.pluginId, {
                              [field.key]: nextVal,
                            });
                          }}
                          options={field.options.map((opt) => ({
                            value: opt.value,
                            label: resolvePluginLocalizedText(
                              opt.label,
                              activeLocale,
                              opt.value,
                              80
                            ),
                          }))}
                        />
                      )}
                      {field.type === "number" && (
                        <Input
                          type="number"
                          className="h-8 text-xs"
                          value={String(val)}
                          min={field.min}
                          max={field.max}
                          step={field.step ?? 1}
                          onChange={(ev) => {
                            const parsed = Number(ev.target.value);
                            if (Number.isFinite(parsed)) {
                              pluginRegistry.updatePluginConfig(item.pluginId, {
                                [field.key]: parsed,
                              });
                            }
                          }}
                        />
                      )}
                      {(field.type === "string" || field.type === "hotkey") && (
                        <Input
                          type="text"
                          className="h-8 text-xs"
                          value={String(val)}
                          onChange={(ev) => {
                            pluginRegistry.updatePluginConfig(item.pluginId, {
                              [field.key]: ev.target.value,
                            });
                          }}
                        />
                      )}
                      {field.type === "secret" && (
                        <Input
                          type="password"
                          className="h-8 text-xs"
                          autoComplete="off"
                          value={String(val)}
                          placeholder={t("plugins.secretPlaceholder")}
                          onChange={(ev) => {
                            pluginRegistry.updatePluginConfig(item.pluginId, {
                              [field.key]: ev.target.value,
                            });
                          }}
                        />
                      )}
                    </div>
                  );
                })}
                <div className="flex justify-end pt-1">
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-7 gap-1.5 text-xs text-muted-foreground"
                    onClick={() => pluginRegistry.resetPluginConfig(item.pluginId)}
                  >
                    <RotateCcw className="size-3.5" />
                    {t("plugins.resetConfigBtn")}
                  </Button>
                </div>
              </div>
            ) : (
              <PluginSlotErrorBoundary pluginId={item.pluginId}>
                <PluginIframeSandbox
                  pluginId={item.pluginId}
                  entryPath={entryPath}
                  permissions={item.permissions}
                  title={item.label}
                  hostContext={hostContext}
                  className="h-[300px] w-full rounded-lg border border-border/70 bg-background"
                />
              </PluginSlotErrorBoundary>
            )}
          </Card>
        );
      })}
    </>
  );
}

/**
 * Declarative native UI mount renderer for ABI v1.3 custom `.kpk` plugins.
 * Renders 100% host-styled buttons/menus with strict overflow caps and compiles out of Store builds.
 */
export function PluginSlotMount(props: PluginSlotMountProps) {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    return null;
  }
  return <PluginSlotMountInner {...props} />;
}
