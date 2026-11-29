import { useEffect, useMemo, useRef, useState } from 'react';
import { Animated, Pressable, RefreshControl, ScrollView, StyleSheet, Text, View } from 'react-native';
import { router, useIsFocused } from 'expo-router';
import { StatusBar } from 'expo-status-bar';
import type { Device } from '@sikemux/protocol';

import { AccountSheet } from '@/account/AccountSheet';
import { Avatar } from '@/account/Avatar';
import { retryHosts, useAccountHosts } from '@/account/session';
import { resumePendingOutboxes } from '@/chat/useChat';
import { useDeviceBackdrop } from '@/devices/backdrop';
import { FacesContext } from '@/devices/Buddy';
import { CrewContext, useCrewOf } from '@/devices/Crew';
import { HostBody } from '@/devices/HostContent';
import { AccountHostCard, AccountNote, BringItIn, HostSlot } from '@/devices/HostOnboarding';
import { HostsSheet, NewChatHostSheet } from '@/devices/HostsSheet';
import { HostSwitcher } from '@/devices/HostSwitcher';
import { liveOf, reloadDevices, useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { deviceName, type PairedDevice } from '@/devices/paired';
import { useDevicePalette } from '@/devices/palette';
import { UnifiedHome } from '@/devices/UnifiedHome';
import { useT } from '@/i18n';
import { BackdropContext } from '@/ui/Backdrop';
import { IconButton } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { Screen, useBottomGap } from '@/ui/screen';
import { isLight, PaletteProvider, type Palette, typeFor, useColors, useStyles } from '@/ui/theme';

/** Onboarding shown directly at root when 0 hosts are paired. */
function EmptyHome({ unpaired, loaded, problem }: { unpaired: Device[]; loaded: boolean; problem?: string }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const bottom = useBottomGap();
  const [account, setAccount] = useState(false);
  const [addingAt, setAddingAt] = useState<number>();
  const adding = addingAt === unpaired.length;
  const empty = unpaired.length === 0 && loaded;
  const list = useRef<ScrollView>(null);
  const reveal = useRef(false);
  const [refreshing, setRefreshing] = useState(false);

  const refresh = () => {
    setRefreshing(true);
    retryHosts();
    void reloadDevices().finally(() => setRefreshing(false));
  };

  return (
    <Screen>
      <View style={styles.nav}>
        <Text style={styles.title} accessibilityRole="header">
          {t('Home')}
        </Text>
        {unpaired.length > 0 ? (
          <IconButton
            name="IconPlus"
            label={t('Pair a host')}
            onPress={() => {
              haptics.tap();
              reveal.current = true;
              setAddingAt(unpaired.length);
            }}
          />
        ) : null}
        <Pressable onPress={() => setAccount(true)} accessibilityRole="button" accessibilityLabel={t('Account')} style={styles.account}>
          <Avatar size={28} />
        </Pressable>
      </View>
      <ScrollView
        ref={list}
        showsVerticalScrollIndicator={false}
        contentContainerStyle={[styles.onboardingList, { paddingBottom: bottom + 12 }]}
        refreshControl={<RefreshControl refreshing={refreshing} onRefresh={refresh} />}
        onContentSizeChange={() => {
          if (!reveal.current) return;
          reveal.current = false;
          list.current?.scrollToEnd({ animated: true });
        }}>
        {unpaired.map((host) => (
          <AccountHostCard key={host.key} host={host} />
        ))}
        {unpaired.length === 0 && !loaded ? <AccountNote problem={problem} /> : null}
        {empty || adding ? (
          <>
            <HostSlot onDismiss={adding && unpaired.length > 0 ? () => setAddingAt(undefined) : undefined} />
            <BringItIn />
          </>
        ) : null}
        {unpaired.length > 0 && problem ? <AccountNote problem={problem} /> : null}
      </ScrollView>
      <AccountSheet visible={account} onClose={() => setAccount(false)} />
    </Screen>
  );
}

/** Single-host wrapper that provides that host's theme, backdrop, faces and crew, then renders the Home header + body. */
function ScopedHostHome({
  core,
  devices,
  accountHosts,
  selectedCore,
  watching,
  onSelect,
  onOpenHosts,
  onManageHost,
  onOpenAccount,
}: {
  core: string;
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  selectedCore: string | null;
  watching: boolean;
  onSelect: (core: string | null) => void;
  onOpenHosts: () => void;
  onManageHost: (device: PairedDevice) => void;
  onOpenAccount: () => void;
}) {
  const palette = useDevicePalette(core);
  const backdrop = useDeviceBackdrop(core);
  const live = useLive(core, watching);
  const agents = live.snapshot?.workspace.agents;
  const style = live.snapshot?.faceStyle;
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );
  const crew = useCrewOf(live.snapshot);

  return (
    <PaletteProvider value={palette}>
      <BackdropContext.Provider value={backdrop}>
        <FacesContext.Provider value={faces}>
          <CrewContext value={crew}>
            <StatusBar style={isLight(palette) ? 'dark' : 'light'} />
            <ScopedHostHomeInner
              key={core}
              core={core}
              devices={devices}
              accountHosts={accountHosts}
              selectedCore={selectedCore}
              watching={watching}
              onSelect={onSelect}
              onOpenHosts={onOpenHosts}
              onManageHost={onManageHost}
              onOpenAccount={onOpenAccount}
            />
          </CrewContext>
        </FacesContext.Provider>
      </BackdropContext.Provider>
    </PaletteProvider>
  );
}

function ScopedHostHomeInner({
  core,
  devices,
  accountHosts,
  selectedCore,
  watching,
  onSelect,
  onOpenHosts,
  onManageHost,
  onOpenAccount,
}: {
  core: string;
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  selectedCore: string | null;
  watching: boolean;
  onSelect: (core: string | null) => void;
  onOpenHosts: () => void;
  onManageHost: (device: PairedDevice) => void;
  onOpenAccount: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const device = devices.find((known) => known.core === core);
  const onAccount = accountHosts.find((host) => host.key === core);
  const live = useLive(core, watching);
  const status = useHostStatus(core, watching);
  const quietReconnect = useQuietReconnect(core);
  const showOnline = status.online || (status.stale && quietReconnect);
  const snapshot = live.snapshot;
  const scope = snapshot?.workspace.projects.find((project) => project.id === device?.project);
  const starts = device?.access === 'full' && status.online;
  const hostName = onAccount?.name || (device ? deviceName(device, t) : t('Host'));
  const many = devices.length > 1;
  const [searching, setSearching] = useState(false);
  const [picking, setPicking] = useState(false);
  const [scrolled] = useState(() => new Animated.Value(0));

  return (
    <Screen>
      <View style={styles.nav}>
        {many ? (
          <Text style={styles.title} accessibilityRole="header">
            {t('Home')}
          </Text>
        ) : (
          <View style={styles.singleHead}>
            <Text style={styles.singleName} numberOfLines={1} accessibilityRole="header">
              {hostName}
            </Text>
            <View style={showOnline ? styles.online : styles.offline} accessibilityLabel={showOnline ? t('Online') : t('Offline')} />
          </View>
        )}
        <View style={styles.navEnd}>
          {snapshot && status.online && !searching ? (
            <IconButton
              name="IconSearch"
              label={t('Search chats')}
              onPress={() => {
                haptics.tap();
                setSearching(true);
              }}
            />
          ) : null}
          {snapshot && starts ? (
            <Pressable
              onPress={() => {
                haptics.tap();
                router.push(scope ? `/device/${core}/new?project=${encodeURIComponent(scope.id)}` : `/device/${core}/new`);
              }}
              hitSlop={6}
              style={({ pressed }) => [styles.navButton, pressed && { opacity: 0.6 }]}
              accessibilityRole="button"
              accessibilityLabel={t('New chat')}>
              <Icon name="IconPlus" size={20} color={colors.ink} />
            </Pressable>
          ) : null}
          {!many ? (
            <IconButton
              name="IconMore"
              label={t('Manage hosts')}
              onPress={() => {
                haptics.tap();
                onOpenHosts();
              }}
            />
          ) : null}
          <Pressable onPress={onOpenAccount} accessibilityRole="button" accessibilityLabel={t('Account')} style={styles.account}>
            <Avatar size={28} />
          </Pressable>
        </View>
      </View>
      {many ? (
        <HostSwitcher
          devices={devices}
          accountHosts={accountHosts}
          selectedCore={selectedCore}
          watching={watching}
          onSelect={onSelect}
          onOpenHosts={onOpenHosts}
          onManageHost={onManageHost}
        />
      ) : null}
      <HostBody
        key={core}
        core={core}
        searching={searching}
        onCloseSearch={() => setSearching(false)}
        picking={picking}
        onOpenPick={() => setPicking(true)}
        onClosePick={() => setPicking(false)}
        scrolled={scrolled}
      />
    </Screen>
  );
}

/**
 * The phone's root screen: clean onboarding when 0 hosts are paired, direct single-host Home when 1 host is paired,
 * and Unified Cross-Device Home with 1-tap Host Switcher Pills when 2+ hosts are paired.
 */
export function HomeScreen({ devices }: { devices: PairedDevice[] }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const focused = useIsFocused();
  const { hosts: accountHosts, loaded, problem } = useAccountHosts();
  const unpaired = useMemo(
    () => accountHosts.filter((host) => !devices.some((device) => device.core === host.key)),
    [accountHosts, devices],
  );
  const [selectedCore, setSelectedCore] = useState<string | null>(null);
  const [hostsOpen, setHostsOpen] = useState(false);
  const [manageHost, setManageHost] = useState<PairedDevice | null>(null);
  const [accountOpen, setAccountOpen] = useState(false);
  const [newChatPickOpen, setNewChatPickOpen] = useState(false);

  useEffect(() => {
    resumePendingOutboxes();
  }, []);

  // Keep selectedCore valid when hosts are added or forgotten.
  const activeCore =
    devices.length === 1 ? devices[0].core : selectedCore && devices.some((device) => device.core === selectedCore) ? selectedCore : null;

  const fullAccessDevices = useMemo(() => devices.filter((device) => device.access === 'full'), [devices]);

  const startNewChatInAll = () => {
    haptics.tap();
    const onlineFull = fullAccessDevices.filter((device) => liveOf(device.core).status === 'open');
    if (onlineFull.length === 1) {
      router.push(`/device/${onlineFull[0].core}/new`);
      return;
    }
    if (fullAccessDevices.length === 1) {
      router.push(`/device/${fullAccessDevices[0].core}/new`);
      return;
    }
    setNewChatPickOpen(true);
  };

  if (devices.length === 0) {
    return <EmptyHome unpaired={unpaired} loaded={loaded} problem={problem} />;
  }

  return (
    <>
      {activeCore ? (
        <ScopedHostHome
          core={activeCore}
          devices={devices}
          accountHosts={accountHosts}
          selectedCore={activeCore}
          watching={focused}
          onSelect={setSelectedCore}
          onOpenHosts={() => {
            setManageHost(null);
            setHostsOpen(true);
          }}
          onManageHost={(device) => {
            setManageHost(device);
            setHostsOpen(true);
          }}
          onOpenAccount={() => setAccountOpen(true)}
        />
      ) : (
        <Screen>
          <StatusBar style="light" />
          <View style={styles.nav}>
            <Text style={styles.title} accessibilityRole="header">
              {t('Home')}
            </Text>
            <View style={styles.navEnd}>
              {fullAccessDevices.length > 0 ? (
                <Pressable
                  onPress={startNewChatInAll}
                  hitSlop={6}
                  style={({ pressed }) => [styles.navButton, pressed && { opacity: 0.6 }]}
                  accessibilityRole="button"
                  accessibilityLabel={t('New chat')}>
                  <Icon name="IconPlus" size={20} color={colors.ink} />
                </Pressable>
              ) : null}
              <Pressable
                onPress={() => setAccountOpen(true)}
                accessibilityRole="button"
                accessibilityLabel={t('Account')}
                style={styles.account}>
                <Avatar size={28} />
              </Pressable>
            </View>
          </View>
          <HostSwitcher
            devices={devices}
            accountHosts={accountHosts}
            selectedCore={null}
            watching={focused}
            onSelect={setSelectedCore}
            onOpenHosts={() => {
              setManageHost(null);
              setHostsOpen(true);
            }}
            onManageHost={(device) => {
              setManageHost(device);
              setHostsOpen(true);
            }}
          />
          <UnifiedHome
            devices={devices}
            accountHosts={accountHosts}
            unpaired={unpaired}
            watching={focused}
            onSelectHost={(core) => setSelectedCore(core)}
          />
        </Screen>
      )}
      <HostsSheet
        visible={hostsOpen}
        devices={devices}
        selectedCore={activeCore}
        initialHost={manageHost}
        onSelect={setSelectedCore}
        onClose={() => {
          setHostsOpen(false);
          setManageHost(null);
        }}
      />
      <NewChatHostSheet
        visible={newChatPickOpen}
        devices={fullAccessDevices}
        accountHosts={accountHosts}
        onPick={(core) => router.push(`/device/${core}/new`)}
        onClose={() => setNewChatPickOpen(false)}
      />
      <AccountSheet visible={accountOpen} onClose={() => setAccountOpen(false)} />
    </>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    nav: { height: 54, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 16, paddingRight: 8 },
    title: { ...type.title, flex: 1, fontSize: 26 },
    singleHead: { flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8 },
    singleName: { ...type.title, fontSize: 24, flexShrink: 1 },
    online: {
      width: 7,
      height: 7,
      borderRadius: 4,
      backgroundColor: colors.live,
      shadowColor: colors.live,
      shadowOpacity: 1,
      shadowRadius: 5,
      shadowOffset: { width: 0, height: 0 },
    },
    offline: { width: 7, height: 7, borderRadius: 4, borderWidth: 1.5, borderColor: colors.rest },
    navEnd: { flexDirection: 'row', alignItems: 'center' },
    navButton: { width: 42, height: 44, alignItems: 'center', justifyContent: 'center' },
    account: { width: 42, height: 44, alignItems: 'center', justifyContent: 'center' },
    onboardingList: { paddingHorizontal: 16, paddingTop: 6, gap: 10 },
  });
};
