import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Tracks a transient "copied" state (either a boolean flag or a specific copied item key)
 * and automatically resets it after `timeoutMs`, cleaning up pending timers on unmount.
 */
export function useCopiedFlag(timeoutMs = 1800) {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  const clear = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    setCopiedKey(null);
  }, []);

  const markCopied = useCallback(
    (key = "default") => {
      setCopiedKey(key);
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setCopiedKey(null);
      }, timeoutMs);
    },
    [timeoutMs]
  );

  useEffect(() => clear, [clear]);

  return {
    copied: copiedKey !== null,
    copiedKey,
    markCopied,
    clear,
  };
}
