let bossKeyRecordingActive = false;

export function isBossKeyRecordingActive(): boolean {
  return bossKeyRecordingActive;
}

export function setBossKeyRecordingActive(active: boolean): void {
  bossKeyRecordingActive = active;
}
