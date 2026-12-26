import * as React from "react"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"
import { Tabs as TabsPrimitive } from "radix-ui"

function Tabs({
  className,
  orientation = "horizontal",
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Root>) {
  return (
    <TabsPrimitive.Root
      data-slot="tabs"
      data-orientation={orientation}
      className={cn(
        "group/tabs flex gap-2 data-horizontal:flex-col",
        className
      )}
      {...props}
    />
  )
}

const tabsListVariants = cva(
  "group/tabs-list inline-flex w-fit items-center justify-center rounded-lg p-[3px] text-muted-foreground group-data-horizontal/tabs:h-9 group-data-vertical/tabs:h-fit group-data-vertical/tabs:flex-col data-[variant=line]:rounded-none",
  {
    variants: {
      variant: {
        default: "bg-muted",
        line: "gap-1 bg-transparent",
      },
    },
    defaultVariants: {
      variant: "default",
    },
  }
)

function TabsList({
  className,
  variant = "default",
  sliding = false,
  children,
  ...props
}: React.ComponentProps<typeof TabsPrimitive.List> &
  VariantProps<typeof tabsListVariants> & {
    sliding?: boolean
  }) {
  const listRef = React.useRef<HTMLDivElement | null>(null)
  const useIsomorphicLayoutEffect =
    typeof window !== "undefined" ? React.useLayoutEffect : React.useEffect

  useIsomorphicLayoutEffect(() => {
    if (!sliding) return
    const list = listRef.current
    if (!list) return

    let disposed = false
    let rafId = 0

    const measure = () => {
      if (disposed) return
      const active = list.querySelector<HTMLElement>('[role="tab"][data-state="active"]')
      if (!active || active.offsetWidth <= 0) {
        list.removeAttribute("data-indicator-ready")
        return
      }
      list.style.setProperty("--ku-tab-x", `${active.offsetLeft}px`)
      list.style.setProperty("--ku-tab-w", `${active.offsetWidth}px`)
      if (list.getAttribute("data-indicator-ready") !== "true") {
        list.setAttribute("data-indicator-ready", "true")
      }
    }

    const scheduleMeasure = () => {
      if (rafId) window.cancelAnimationFrame(rafId)
      rafId = window.requestAnimationFrame(() => {
        rafId = 0
        measure()
      })
    }

    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            measure()
          })
        : null

    const observedTabs = new Set<Element>()
    const syncObservedTabs = () => {
      if (!ro) return
      const currentTabs = new Set(Array.from(list.querySelectorAll('[role="tab"]')))
      for (const el of observedTabs) {
        if (!currentTabs.has(el)) {
          ro.unobserve(el)
          observedTabs.delete(el)
        }
      }
      for (const el of currentTabs) {
        if (!observedTabs.has(el)) {
          ro.observe(el)
          observedTabs.add(el)
        }
      }
    }

    measure()
    ro?.observe(list)
    syncObservedTabs()

    const mo = new MutationObserver((records) => {
      if (records.some((r) => r.type === "childList")) {
        syncObservedTabs()
      }
      measure()
    })
    mo.observe(list, {
      attributes: true,
      attributeFilter: ["data-state", "aria-selected"],
      subtree: true,
      childList: true,
      characterData: true,
    })

    window.addEventListener("resize", scheduleMeasure)
    const fontsReady =
      typeof document !== "undefined" && "fonts" in document && document.fonts?.ready
        ? document.fonts.ready
        : null
    if (fontsReady) {
      void fontsReady.then(() => {
        if (!disposed) measure()
      })
    }

    return () => {
      disposed = true
      if (rafId) window.cancelAnimationFrame(rafId)
      mo.disconnect()
      ro?.disconnect()
      observedTabs.clear()
      window.removeEventListener("resize", scheduleMeasure)
    }
  }, [sliding])

  return (
    <TabsPrimitive.List
      ref={listRef}
      data-slot="tabs-list"
      data-variant={variant}
      data-sliding={sliding ? "true" : undefined}
      className={cn(
        tabsListVariants({ variant }),
        sliding && "relative",
        className
      )}
      {...props}
    >
      {children}
    </TabsPrimitive.List>
  )
}

function TabsTrigger({
  className,
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Trigger>) {
  return (
    <TabsPrimitive.Trigger
      data-slot="tabs-trigger"
      className={cn(
        "relative z-[1] inline-flex h-[calc(100%-1px)] flex-1 items-center justify-center gap-1.5 rounded-md border border-transparent px-2 py-1 text-sm font-medium whitespace-nowrap text-foreground/60 transition-colors duration-150 group-data-vertical/tabs:w-full group-data-vertical/tabs:justify-start hover:text-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-1 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-50 has-data-[icon=inline-end]:pr-1.5 has-data-[icon=inline-start]:pl-1.5 dark:text-muted-foreground dark:hover:text-foreground group-data-[variant=default]/tabs-list:data-active:shadow-sm group-data-[variant=line]/tabs-list:data-active:shadow-none [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
        "group-data-[variant=line]/tabs-list:bg-transparent group-data-[variant=line]/tabs-list:data-active:bg-transparent dark:group-data-[variant=line]/tabs-list:data-active:border-transparent dark:group-data-[variant=line]/tabs-list:data-active:bg-transparent",
        "data-active:bg-background data-active:text-foreground dark:data-active:border-input dark:data-active:bg-input/30 dark:data-active:text-foreground",
        "after:absolute after:bg-foreground after:opacity-0 after:transition-opacity group-data-horizontal/tabs:after:inset-x-0 group-data-horizontal/tabs:after:bottom-[-5px] group-data-horizontal/tabs:after:h-0.5 group-data-vertical/tabs:after:inset-y-0 group-data-vertical/tabs:after:-right-1 group-data-vertical/tabs:after:w-0.5 group-data-[variant=line]/tabs-list:data-active:after:opacity-100",
        className
      )}
      {...props}
    />
  )
}

function TabsContent({
  className,
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Content>) {
  return (
    <TabsPrimitive.Content
      data-slot="tabs-content"
      className={cn("ku-tabs-panel flex-1 text-sm outline-none", className)}
      {...props}
    />
  )
}

export { Tabs, TabsList, TabsTrigger, TabsContent, tabsListVariants }
