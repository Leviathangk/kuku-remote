export interface DesktopUnlockPreference {
  enabled: boolean;
  password: string;
  // Legacy entries remain manual until the owner re-enters the password on a paired host.
  hostKey?: string;
}

type Submit = (host: string, target: string, key: string, password: string | null) => Promise<boolean>;

export async function unlockOnFirstFrame(
  host: string,
  target: string,
  preference: DesktopUnlockPreference | undefined,
  current: () => boolean,
  submit: Submit
): Promise<void> {
  if (!preference?.enabled || !preference.hostKey || !preference.password || !current()) return;
  const { hostKey, password } = preference;
  const started = performance.now();
  const ready = await submit(host, target, hostKey, null);
  if (!ready || performance.now() - started >= 4000 || !current()) return;
  await submit(host, target, hostKey, password);
}
