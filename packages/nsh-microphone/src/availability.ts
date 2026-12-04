import { cleanup, effect, lifecycle, signal } from "nsh";
import { asRecorderError, type RecorderError } from "./errors";
import type { PermissionState } from "./options";
import { Recorder } from "./recorder";

export interface Availability {
  permission: PermissionState;
  hasInputDevice: boolean;
}

export type AvailabilityState =
  | { status: "checking" }
  | { status: "ready"; availability: Availability }
  | { status: "failed"; error: RecorderError };

export interface MicrophoneAvailability {
  state(): AvailabilityState;
  refresh(): void;
}

export interface UseMicrophoneAvailabilityOptions {
  recorder?: Recorder;
}

export function useMicrophoneAvailability(
  options: UseMicrophoneAvailabilityOptions = {},
): MicrophoneAvailability {
  const recorder = options.recorder ?? new Recorder();
  const state = signal<AvailabilityState>({ status: "checking" });
  let shown = "checking";
  let latest = 0;
  let gone = false;

  const show = (next: AvailabilityState) => {
    const key = describeKey(next);
    if (key === shown) return;
    shown = key;
    state.set(next);
  };

  const check = () => {
    if (gone) return;
    const attempt = ++latest;
    readAll(recorder).then(
      (next) => {
        if (attempt === latest) show(next);
      },
      (error: unknown) => {
        if (attempt === latest) show({ status: "failed", error: asRecorderError(error) });
      },
    );
  };

  effect(() => {
    if (lifecycle() === "active") check();
  });
  cleanup(() => {
    gone = true;
    latest += 1;
  });
  return { state: () => state(), refresh: check };
}

async function readAll(recorder: Recorder): Promise<AvailabilityState> {
  const permission = await recorder.checkPermissions();
  const devices = await recorder.listInputDevices();
  return { status: "ready", availability: { permission, hasInputDevice: devices.length > 0 } };
}

function describeKey(state: AvailabilityState): string {
  if (state.status === "ready") return `ready ${JSON.stringify(state.availability)}`;
  if (state.status === "failed") return `failed ${state.error.code}`;
  return "checking";
}
