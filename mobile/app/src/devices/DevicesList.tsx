import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Pressable, RefreshControl, ScrollView, Share, StyleSheet, Text, View } from 'react-native';
import { router, useIsFocused } from 'expo-router';
import { useUser } from '@clerk/expo';
import * as Clipboard from 'expo-clipboard';
import type { Device } from '@sikemux/protocol';

import { AccountSheet } from '@/account/AccountSheet';
import { Avatar } from '@/account/Avatar';
import { providerName } from '@/account/providers';
import { retryHosts, useAccountHosts } from '@/account/session';
import { reloadDevices, retry, useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { resumePendingOutboxes } from '@/chat/useChat';
import { ASKING_AFTER_MS, retryJoin, useHostJoin } from '@/devices/hostJoins';
import { channelLabel, deviceKind, deviceName, type PairedDevice } from '@/devices/paired';
import { summary } from '@/devices/status';
import { useT } from '@/i18n';
import { haptics } from '@/ui/haptics';
import { DeviceIcon, Icon } from '@/ui/Icon';
import { Button, IconButton } from '@/ui/controls';
import { Screen, useBottomGap } from '@/ui/screen';
import { Working } from '@/devices/AgentMarks';
import { AgentFace, FacesContext } from '@/devices/Buddy';
import { fonts, type Palette, radius, typeFor, useColors, useStyles } from '@/ui/theme';

/** `onAccount` is the host as the account lists it; `offAccount` says the account no longer lists it, as after a reinstall. */
function DeviceCard({ device, onAccount, offAccount }: { device: PairedDevice; onAccount?: Device; offAccount: boolean }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();

  // Every host on the list streams its view while the list shows; one opened keeps its own connection.
  const showing = useIsFocused();
  const live = useLive(device.core, showing);
  const status = useHostStatus(device.core, showing);
  const quietReconnect = useQuietReconnect(device.core);
  // A host being reached again keeps its card lit until a try fails, so cards don't flicker on every retry.
  const away = !status.online && !(status.connecting && !status.problem);
  const showOnline = status.online || (status.stale && quietReconnect);
  const snapshot = showOnline ? live.snapshot : undefined;
  const working = snapshot?.inbox.working ?? 0;
  const rollup = snapshot?.inbox.rollup;
  const background = (rollup?.subagents ?? 0) + (rollup?.tasks ?? 0);
  const busy = (snapshot?.inbox.agents ?? []).filter((agent) => agent.turn?.state === 'working' || agent.background);
  const work = [
    working ? t('{count} working', { count: working }) : null,
    background ? t('{count} in the background', { count: background }) : null,
  ]
    .filter(Boolean)
    .join(' · ');
  const channel = channelLabel(device.channel);
  const state = offAccount ? t('Not on your account') : snapshot ? summary(snapshot, t) : showOnline ? t('Connecting…') : status.line;
  const meta = device.access === 'watch' ? t('Watch only · {state}', { state }) : state;
  const agents = snapshot?.workspace.agents;
  const style = snapshot?.faceStyle;
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );

  return (
    <FacesContext.Provider value={faces}>
      <Pressable
        onPress={() => router.push(`/device/${device.core}`)}
        accessibilityRole="button"
        style={({ pressed }) => [styles.card, away && styles.away, pressed && { opacity: 0.85 }]}>
        <View style={styles.head}>
          <View style={styles.glyph}>
            <DeviceIcon kind={deviceKind(device.model)} color={away ? colors.tertiary : colors.ink} />
            <View style={[styles.presence, away ? styles.presenceOff : styles.presenceOn]} />
          </View>
          <View style={{ flex: 1 }}>
            <Text style={[styles.name, away && { color: colors.tertiary }]} numberOfLines={1}>
              {onAccount?.name || deviceName(device, t)}
            </Text>
            <Text style={styles.meta} numberOfLines={1}>
              {channel ? `${channel} · ${meta}` : meta}
            </Text>
          </View>
          <Icon name="IconChevron" size={14} color={colors.rest} />
        </View>
        {busy.length ? (
          <View style={styles.work}>
            <View style={styles.faces}>
              {busy.slice(0, 4).map((agent, index) => (
                <View key={agent.agentId} style={[styles.face, index > 0 && styles.faceAfter]}>
                  <AgentFace agentId={agent.agentId} provider={agent.cli} turn={agent.turn} size={18} />
                </View>
              ))}
            </View>
            <Text style={styles.workText}>{work}</Text>
            {working ? <Working /> : null}
          </View>
        ) : null}
      </Pressable>
    </FacesContext.Provider>
  );
}

/** A host signed in to the same account that this phone has not paired with yet: joining it, or why that stopped. */
function AccountHostCard({ host }: { host: Device }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const join = useHostJoin(host.key);
  const failure = join && 'stopped' in join ? join.stopped : undefined;
  const since = join && 'joining' in join ? join.joining : undefined;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (since === undefined) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.max(0, since + ASKING_AFTER_MS - Date.now()));
    return () => clearTimeout(timer);
  }, [since]);
  const asking = since !== undefined && now - since >= ASKING_AFTER_MS;
  const channel = channelLabel(host.channel);
  const line = failure?.title ?? (asking ? t('Waiting for {host} to allow this phone', { host: host.name }) : t('Connecting…'));
  return (
    <View style={[styles.card, failure && styles.away]}>
      <View style={styles.head}>
        <View style={styles.glyph}>
          <DeviceIcon kind="laptop" color={failure ? colors.tertiary : colors.ink} />
          <View style={[styles.presence, failure ? styles.presenceOff : styles.presenceOn]} />
        </View>
        <View style={{ flex: 1 }}>
          <Text style={[styles.name, failure && { color: colors.tertiary }]} numberOfLines={1}>
            {host.name}
          </Text>
          <Text style={styles.meta} numberOfLines={1}>
            {channel ? `${channel} · ${line}` : line}
          </Text>
        </View>
        {failure ? <Button title={t('Try again')} onPress={() => retryJoin(host)} /> : <Working />}
      </View>
      {failure ? (
        <Text style={styles.why} numberOfLines={2}>
          {failure.detail}
        </Text>
      ) : null}
    </View>
  );
}

const DOWNLOAD = 'https://sikemux.com/phone?utm_source=android-app&utm_medium=share';

/** Where the next host lands: it turns into that host's row once it signs in to the account. */
function HostSlot({ onDismiss }: { onDismiss?: () => void }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.slot}>
      <View style={styles.slotTile}>
        <DeviceIcon kind="laptop" size={22} color={colors.tertiary} />
      </View>
      <View style={{ flex: 1 }}>
        <Text style={styles.slotTitle}>{t('Your computer goes here')}</Text>
        <View style={styles.watching}>
          <Working />
          <Text style={styles.watchingText}>{t('Watching the account')}</Text>
        </View>
      </View>
      {onDismiss ? <IconButton name="IconClose" label={t('Stop adding a host')} onPress={onDismiss} /> : null}
    </View>
  );
}

/** Where the list stands while the account's hosts are still being read, or could not be. */
function AccountNote({ problem }: { problem?: string }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.note} accessibilityLiveRegion="polite">
      {problem ? null : <Working />}
      <Text style={styles.noteText}>
        {problem ? t("Couldn't list the hosts on your account.") : t('Looking for hosts on your account')}
      </Text>
      {problem ? <Button title={t('Try again')} onPress={retryHosts} /> : null}
    </View>
  );
}

function Step({ number, children }: { number: number; children: ReactNode }) {
  const styles = useStyles(makeStyles);
  return (
    <View style={styles.step}>
      <View style={styles.stepNumber}>
        <Text style={styles.stepNumberText} maxFontSizeMultiplier={1.3}>
          {number}
        </Text>
      </View>
      <Text style={styles.stepText}>{children}</Text>
    </View>
  );
}

/** A sentence whose one {placeholder} is filled with `value` in bold. */
function Strong({ sentence, value }: { sentence: string; value: string }) {
  const styles = useStyles(makeStyles);
  const [before, after = ''] = sentence.split(/\{\w+\}/);
  return (
    <>
      {before}
      <Text style={styles.strong}>{value}</Text>
      {after}
    </>
  );
}

function Chip({ title, primary, onPress }: { title: string; primary?: boolean; onPress: () => void }) {
  const styles = useStyles(makeStyles);
  return (
    <Pressable
      onPress={onPress}
      hitSlop={4}
      accessibilityRole="button"
      style={({ pressed }) => [styles.chip, primary && styles.chipPrimary, pressed && { opacity: 0.85 }]}>
      <Text style={[styles.chipText, primary && styles.chipTextPrimary]}>{title}</Text>
    </Pressable>
  );
}

/** How to bring a host in: install Sikemux there and sign in to this account; the phone then connects by itself. */
function BringItIn() {
  const styles = useStyles(makeStyles);
  const t = useT();
  const { user } = useUser();
  const [copied, setCopied] = useState(false);
  const account = [providerName(user?.externalAccounts[0]?.provider), user?.primaryEmailAddress?.emailAddress].filter(Boolean).join(' · ');

  useEffect(() => {
    if (!copied) return;
    const reset = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(reset);
  }, [copied]);

  const send = () => {
    Share.share({ message: DOWNLOAD }).catch(() => {});
  };
  const copy = () => {
    Clipboard.setStringAsync(DOWNLOAD)
      .then(() => setCopied(true))
      .catch((error: unknown) => console.warn('sikemux: could not copy the download link', error));
  };

  return (
    <View style={styles.how}>
      <Text style={styles.howTitle}>{t('Bring it in')}</Text>
      <View style={styles.steps}>
        <Step number={1}>
          <Strong sentence={t('Get Sikemux from {site}')} value="sikemux.com" />
        </Step>
        <Step number={2}>
          <Strong sentence={t('Sign in with {account}')} value={account || t('this account')} />
        </Step>
        <Step number={3}>{t('It shows up here and connects by itself')}</Step>
      </View>
      <View style={styles.chips}>
        <Chip primary title={t('Send me the link')} onPress={send} />
        <Chip title={copied ? t('Copied') : t('Copy link')} onPress={copy} />
        <Chip title={t('Have a code?')} onPress={() => router.push('/host-sign-in')} />
      </View>
    </View>
  );
}

export function DevicesList({ devices }: { devices: PairedDevice[] }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const bottom = useBottomGap();
  const [account, setAccount] = useState(false);
  const { hosts, loaded, problem } = useAccountHosts();
  const unpaired = hosts.filter((host) => !devices.some((device) => device.core === host.key));
  const listed = loaded && !problem;
  const count = devices.length + unpaired.length;
  // The slot stays while the list is as long as when + was pressed, so the host that fills it takes its place.
  const [addingAt, setAddingAt] = useState<number>();
  const adding = addingAt === count;
  // With nothing paired, the steps wait until the account has said it has no hosts either.
  const empty = count === 0 && loaded;
  const list = useRef<ScrollView>(null);
  const reveal = useRef(false);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    resumePendingOutboxes();
  }, []);

  const add = () => {
    haptics.tap();
    reveal.current = true;
    setAddingAt(count);
  };

  const refresh = () => {
    setRefreshing(true);
    devices.forEach((device) => retry(device.core));
    retryHosts();
    void reloadDevices().finally(() => setRefreshing(false));
  };

  return (
    <Screen>
      <View style={styles.nav}>
        <Text style={styles.title} accessibilityRole="header">
          {t('Devices')}
        </Text>
        <IconButton name="IconPlus" label={t('Add a host')} onPress={add} />
        <Pressable onPress={() => setAccount(true)} accessibilityRole="button" accessibilityLabel={t('Account')} style={styles.account}>
          <Avatar size={28} />
        </Pressable>
      </View>
      <ScrollView
        ref={list}
        showsVerticalScrollIndicator={false}
        contentContainerStyle={[styles.list, { paddingBottom: bottom + 12 }]}
        refreshControl={<RefreshControl refreshing={refreshing} onRefresh={refresh} />}
        onContentSizeChange={() => {
          if (!reveal.current) return;
          reveal.current = false;
          list.current?.scrollToEnd({ animated: true });
        }}>
        {devices.map((device) => {
          const onAccount = hosts.find((host) => host.key === device.core);
          return <DeviceCard key={device.core} device={device} onAccount={onAccount} offAccount={listed && !onAccount} />;
        })}
        {unpaired.map((host) => (
          <AccountHostCard key={host.key} host={host} />
        ))}
        {count === 0 && !loaded ? <AccountNote problem={problem} /> : null}
        {empty || adding ? (
          <>
            <HostSlot onDismiss={adding && count > 0 ? () => setAddingAt(undefined) : undefined} />
            <BringItIn />
          </>
        ) : null}
        {count > 0 && problem ? <AccountNote problem={problem} /> : null}
      </ScrollView>
      <AccountSheet visible={account} onClose={() => setAccount(false)} />
    </Screen>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    nav: { height: 56, flexDirection: 'row', alignItems: 'center', gap: 8, paddingLeft: 16, paddingRight: 8, marginBottom: 6 },
    account: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
    title: { ...type.title, flex: 1, fontSize: 26 },
    list: { paddingHorizontal: 16, gap: 10 },
    card: { borderRadius: 16, borderWidth: 1, borderColor: colors.border, backgroundColor: colors.raised, overflow: 'hidden' },
    away: { backgroundColor: 'transparent' },
    head: { flexDirection: 'row', alignItems: 'center', gap: 14, paddingVertical: 14, paddingLeft: 16, paddingRight: 14 },
    glyph: { width: 34, height: 34, alignItems: 'center', justifyContent: 'center' },
    presence: { position: 'absolute', right: -1, bottom: 3, width: 10, height: 10, borderRadius: 5, borderWidth: 2.5 },
    presenceOn: { backgroundColor: colors.live, borderColor: colors.raised },
    presenceOff: { backgroundColor: colors.ground, borderColor: colors.rest },
    name: { ...type.heading },
    meta: { ...type.meta, marginTop: 2 },
    why: { ...type.meta, marginTop: -6, paddingLeft: 64, paddingRight: 14, paddingBottom: 14 },
    work: { flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 16, paddingTop: 12, paddingBottom: 14 },
    faces: { flexDirection: 'row' },
    face: { width: 18, height: 18, alignItems: 'center', justifyContent: 'center' },
    faceAfter: { marginLeft: -5 },
    workText: { flex: 1, fontFamily: fonts.ui, fontSize: 13, color: colors.secondary },
    slot: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 12,
      padding: 14,
      borderRadius: radius.row,
      borderWidth: 1.5,
      borderStyle: 'dashed',
      borderColor: colors.borderStrong,
    },
    slotTile: {
      width: 40,
      height: 40,
      borderRadius: radius.control,
      alignItems: 'center',
      justifyContent: 'center',
      backgroundColor: colors.active,
    },
    note: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, paddingVertical: 24, paddingHorizontal: 8 },
    noteText: { ...type.meta, flexShrink: 1, textAlign: 'center' },
    slotTitle: { ...type.row, color: colors.secondary },
    watching: { flexDirection: 'row', alignItems: 'center', gap: 7, marginTop: 3 },
    watchingText: { ...type.meta, fontSize: 12.5 },
    how: {
      marginTop: 8,
      padding: 16,
      borderRadius: radius.card,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.raised,
    },
    howTitle: { fontFamily: fonts.uiSemibold, fontSize: 15, color: colors.ink },
    steps: { marginTop: 10, gap: 9 },
    step: { flexDirection: 'row', alignItems: 'flex-start', gap: 10 },
    stepNumber: {
      minWidth: 20,
      minHeight: 20,
      borderRadius: 10,
      alignItems: 'center',
      justifyContent: 'center',
      backgroundColor: colors.active,
    },
    stepNumberText: { fontFamily: fonts.uiSemibold, fontSize: 11.5, color: colors.ink },
    stepText: { flex: 1, fontFamily: fonts.ui, fontSize: 14, lineHeight: 20, color: colors.secondary },
    strong: { fontFamily: fonts.uiSemibold, color: colors.ink },
    chips: { flexDirection: 'row', flexWrap: 'wrap', gap: 8, marginTop: 14 },
    chip: {
      minHeight: 36,
      paddingHorizontal: 14,
      justifyContent: 'center',
      borderRadius: radius.control,
      borderWidth: 1,
      borderColor: colors.borderStrong,
    },
    chipPrimary: { backgroundColor: colors.ink, borderColor: colors.ink },
    chipText: { fontFamily: fonts.uiSemibold, fontSize: 14, color: colors.ink },
    chipTextPrimary: { color: colors.ground },
  });
};
