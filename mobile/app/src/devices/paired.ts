import { File, Paths } from 'expo-file-system';

import { english, type Say } from '@shared/lib/say';
import type { BackdropLook, BuildChannel, DeviceAccess } from '@shared/wire.generated';
import type { DeviceKind } from '@/ui/Icon';
import { readWhole, writeWhole } from './disk';

export type Access = DeviceAccess;

/** A computer this phone paired with, known by its core's key. */
export type PairedDevice = {
  core: string;
  access: Access;
  pairedAt: number;
  name?: string;
  model?: string;
  channel?: BuildChannel;
  version?: string;
  /** The project the device screen is scoped to; absent shows them all. */
  project?: string;
  /** The host's theme colours as last seen, so its screens open in them before it connects. */
  palette?: Record<string, string>;
  /** The host's pane backdrop as last seen, its picture saved on the phone. */
  backdrop?: { texture: boolean; image?: { id: string; uri: string }; look?: BackdropLook };
  lastSeen?: number;
};

/** Nothing here is secret (a host's key is public), so it lives in a file rather than the Keychain. */
const store = new File(Paths.document, 'paired-devices.json');

let cached: PairedDevice[] | undefined;
let damaged = false;
let writing: Promise<unknown> = Promise.resolve();

function isDeviceList(value: unknown): value is PairedDevice[] {
  return Array.isArray(value) && value.every((device) => typeof device?.core === 'string' && typeof device?.access === 'string');
}

async function load(): Promise<PairedDevice[]> {
  if (!cached) {
    const read = await readWhole(store, isDeviceList);
    damaged ||= read.damaged;
    cached = read.value ?? [];
  }
  return cached;
}

export async function pairedDevices(): Promise<PairedDevice[]> {
  await writing;
  return load();
}

/** Whether the saved list could not be read, so the phone started again with none. */
export function pairedListDamaged(): boolean {
  return damaged;
}

/** Changes run one after another on the latest list, so two at once never undo each other. */
function change(edit: (devices: PairedDevice[]) => PairedDevice[]): Promise<void> {
  const next = writing.then(async () => {
    const before = await load();
    const devices = edit(before);
    const text = JSON.stringify(devices);
    if (text === JSON.stringify(before) && store.exists) return;
    writeWhole(store, text);
    cached = devices;
  });
  writing = next.catch(() => {});
  return next;
}

/** Reads the saved list from disk again. A damaged one was already moved aside, so it reads as a fresh list. */
export function readAgain(): Promise<void> {
  const next = writing.then(() => {
    cached = undefined;
    damaged = false;
  });
  writing = next.catch(() => {});
  return next;
}

export function rememberDevice(device: PairedDevice): Promise<void> {
  return change((devices) => [...devices.filter((known) => known.core !== device.core), device]);
}

/** Changes a host still paired; one forgotten in the meantime stays forgotten. */
export function updateDevice(core: string, update: Partial<PairedDevice>): Promise<void> {
  return change((devices) => devices.map((device) => (device.core === core ? { ...device, ...update } : device)));
}

export function forgetDevice(core: string): Promise<void> {
  return change((devices) => devices.filter((known) => known.core !== core));
}

export function shortKey(key: string): string {
  return key.slice(0, 8);
}

export function deviceName(device: Pick<PairedDevice, 'name' | 'core'>, say: Say = english): string {
  return device.name ?? say('Host {key}', { key: shortKey(device.core) });
}

/** Builds other than the stable release are named, since one host pairs once per channel. */
export function channelLabel(channel: BuildChannel | undefined): string | null {
  if (channel === 'dev') return 'Dev';
  if (channel === 'nightly') return 'Nightly';
  return null;
}

export function deviceKind(model: string | undefined): DeviceKind {
  if (!model) return 'laptop';
  if (/macbook/i.test(model)) return 'laptop';
  if (/mini/i.test(model)) return 'mini';
  return 'desktop';
}
