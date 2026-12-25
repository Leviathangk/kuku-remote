import { GripHorizontal, Maximize2, Minimize2, X } from "lucide-react";
import { useEffect, useRef } from "react";
import { Button } from "@/components/ui/button";
import {
  PluginIframeSandbox,
  type PluginIframeSandboxHostContext,
} from "./PluginIframeSandbox";
import {
  closePluginFloatingPanel,
  toggleMinimizePluginFloatingPanel,
  updatePluginFloatingBounds,
  usePluginFloatingPanels,
} from "./pluginRuntimeBus";

function PluginFloatingDockInner({
  hostContext,
}: {
  hostContext: PluginIframeSandboxHostContext;
}) {
  const panels = usePluginFloatingPanels();
  const dragRef = useRef<{
    pluginId: string;
    startX: number;
    startY: number;
    origX: number;
    origY: number;
  } | null>(null);
  const cleanupDragRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupDragRef.current?.();
      cleanupDragRef.current = null;
    };
  }, []);

  if (panels.length === 0) return null;

  return (
    <>
      {panels.map((panel) => (
        <div
          key={panel.pluginId}
          data-plugin-floating={panel.pluginId}
          className="fixed z-[60] flex flex-col overflow-hidden rounded-xl border border-border bg-background/95 shadow-xl backdrop-blur"
          style={{
            left: panel.x,
            top: panel.y,
            width: panel.minimized ? 220 : panel.width,
            height: panel.minimized ? "auto" : panel.height,
          }}
        >
          <div
            className="flex cursor-grab items-center justify-between gap-2 border-b border-border bg-muted/60 px-2.5 py-1.5 select-none active:cursor-grabbing"
            onPointerDown={(ev) => {
              const tgt = ev.target as HTMLElement | null;
              if (tgt?.closest("button")) return;
              cleanupDragRef.current?.();
              dragRef.current = {
                pluginId: panel.pluginId,
                startX: ev.clientX,
                startY: ev.clientY,
                origX: panel.x,
                origY: panel.y,
              };
              const onMove = (mv: PointerEvent) => {
                if (!dragRef.current) return;
                updatePluginFloatingBounds(dragRef.current.pluginId, {
                  x: dragRef.current.origX + (mv.clientX - dragRef.current.startX),
                  y: dragRef.current.origY + (mv.clientY - dragRef.current.startY),
                });
              };
              const onEnd = () => {
                dragRef.current = null;
                window.removeEventListener("pointermove", onMove);
                window.removeEventListener("pointerup", onEnd);
                window.removeEventListener("pointercancel", onEnd);
                cleanupDragRef.current = null;
              };
              cleanupDragRef.current = onEnd;
              window.addEventListener("pointermove", onMove);
              window.addEventListener("pointerup", onEnd);
              window.addEventListener("pointercancel", onEnd);
            }}
          >
            <div className="flex min-w-0 items-center gap-1.5 text-xs font-medium">
              <GripHorizontal className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="truncate">{panel.title}</span>
            </div>
            <div className="flex shrink-0 items-center gap-0.5">
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                className="size-6"
                onClick={() => toggleMinimizePluginFloatingPanel(panel.pluginId)}
              >
                {panel.minimized ? (
                  <Maximize2 className="size-3" />
                ) : (
                  <Minimize2 className="size-3" />
                )}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                className="size-6"
                onClick={() => closePluginFloatingPanel(panel.pluginId)}
              >
                <X className="size-3" />
              </Button>
            </div>
          </div>
          {!panel.minimized && (
            <PluginIframeSandbox
              pluginId={panel.pluginId}
              entryPath={panel.entryPath}
              permissions={panel.permissions}
              title={panel.title}
              hostContext={hostContext}
              className="min-h-0 flex-1 w-full border-0 bg-background"
            />
          )}
        </div>
      ))}
    </>
  );
}

/**
 * Floating draggable dock for ABI v1.2 `floating.panel` plugins (e.g., AI chat overlays).
 * Completely omitted from App Store builds (`__KUKU_STORE_CHANNEL__`).
 */
export function PluginFloatingDock({
  hostContext,
}: {
  hostContext: PluginIframeSandboxHostContext;
}) {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    return null;
  }
  return <PluginFloatingDockInner hostContext={hostContext} />;
}
