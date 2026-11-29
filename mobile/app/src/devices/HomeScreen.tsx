import { memo, startTransition, useCallback, useEffect, useMemo, useRef, useState } from 'react';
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
import { liveOf, reloadDevices, shallowEqual, useHostSlice, useHostStatus, useLive, useQuietReconnect, type Live } from '@/devices/hub';
import { deviceName, type PairedDevice } from '@/devices/paired';
import { useDevicePalette } from '@/devices/palette';
import { UnifiedHome } from '@/devices/UnifiedHome';
import { useT } from '@/i18n';
import { Backdrop, BackdropContext } from '@/ui/Backdrop';
import { IconButton } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { useDeferredActive } from '@/ui/motion';
import { Screen, useBottomGap } from '@/ui/screen';
import { StackedPane } from '@/ui/StackedPane';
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

const selectFacesAndSnapshot = (live: Live) => ({
  agents: live.snapshot?.workspace.agents,
  style: live.snapshot?.faceStyle,
  snapshot: live.snapshot,
});

/** Single-host wrapper that provides that host's theme, backdrop, faces and crew, then renders the Home header + body. */
function ScopedHostHome({
  core,
  devices,
  accountHosts,
  selectedCore,
  watching,
  active,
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
  active: boolean;
  onSelect: (core: string | null) => void;
  onOpenHosts: () => void;
  onManageHost: (device: PairedDevice) => void;
  onOpenAccount: () => void;
}) {
  const palette = useDevicePalette(core, !active);
  const backdrop = useDeviceBackdrop(core, !active);
  const { agents, style, snapshot } = useHostSlice(core, selectFacesAndSnapshot, shallowEqual, watching, !active);
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );
  const crew = useCrewOf(snapshot);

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
              active={active}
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
  active,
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
  active: boolean;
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
  const live = useLive(core, watching, !active);
  const status = useHostStatus(core, watching, !active);
  const quietReconnect = useQuietReconnect(core, !active);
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
        active={active}
        watching={watching}
      />
    </Screen>
  );
}

/** Kept-alive host pane inside multi-host Home so switching host pills never tears down Screen, HostSwitcher, or tab state. */
const KeptHostPane = memo(function KeptHostPane({
  core,
  active,
  watching,
  searching,
  onCloseSearch,
}: {
  core: string;
  active: boolean;
  watching: boolean;
  searching: boolean;
  onCloseSearch: () => void;
}) {
  const liveActive = useDeferredActive(active);
  const palette = useDevicePalette(core, !liveActive);
  const backdrop = useDeviceBackdrop(core, !liveActive);
  const { agents, style, snapshot } = useHostSlice(core, selectFacesAndSnapshot, shallowEqual, watching, !liveActive);
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );
  const crew = useCrewOf(snapshot);
  const [picking, setPicking] = useState(false);
  const openPick = useCallback(() => setPicking(true), []);
  const closePick = useCallback(() => setPicking(false), []);

  return (
    <PaletteProvider value={palette}>
      <BackdropContext.Provider value={backdrop}>
        <FacesContext.Provider value={faces}>
          <CrewContext value={crew}>
            <View style={[stylesShared.hostPaneBg, { backgroundColor: palette.ground }]}>
              {active ? <Backdrop /> : null}
              <HostBody
                core={core}
                searching={searching}
                onCloseSearch={onCloseSearch}
                picking={picking}
                onOpenPick={openPick}
                onClosePick={closePick}
                active={liveActive}
                watching={watching}
              />
            </View>
          </CrewContext>
        </FacesContext.Provider>
      </BackdropContext.Provider>
    </PaletteProvider>
  );
});

const stylesShared = StyleSheet.create({
  hostPaneBg: { flex: 1 },
});

/** Top-bar action buttons for the selected host pill in multi-host Home, isolated so host ticks never re-render sibling panes. */
function SelectedHostNavActions({
  core,
  device,
  watching,
  searching,
  onSearch,
}: {
  core: string;
  device: PairedDevice | undefined;
  watching: boolean;
  searching: boolean;
  onSearch: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const live = useLive(core, watching, !watching);
  const status = useHostStatus(core, watching, !watching);
  const snapshot = live.snapshot;
  const scope = snapshot?.workspace.projects.find((project) => project.id === device?.project);
  const starts = device?.access === 'full' && status.online;

  return (
    <>
      {snapshot && status.online && !searching ? (
        <IconButton
          name="IconSearch"
          label={t('Search chats')}
          onPress={() => {
            haptics.tap();
            onSearch();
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
    </>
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
  const [visitedCores, setVisitedCores] = useState<string[]>([]);
  const [searchingCore, setSearchingCore] = useState<string | null>(null);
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

  const visitedCoresRef = useRef(visitedCores);
  useEffect(() => {
    visitedCoresRef.current = visitedCores;
  }, [visitedCores]);

  const selectCore = useCallback((core: string | null) => {
    setSelectedCore(core);
    setSearchingCore(null);
    if (core && !visitedCoresRef.current.includes(core)) {
      // Paint the selected host pill on frame 0 before mounting a cold host pane.
      requestAnimationFrame(() => {
        startTransition(() => {
          setVisitedCores((prev) => (prev.includes(core) ? prev : [...prev, core]));
        });
      });
    }
  }, []);

  const keptCores = useMemo(() => {
    const valid = new Set(devices.map((device) => device.core));
    return visitedCores.filter((core) => valid.has(core));
  }, [devices, visitedCores]);

  const activePalette = useDevicePalette(activeCore ?? '', !focused || !activeCore);
  const fullAccessDevices = useMemo(() => devices.filter((device) => device.access === 'full'), [devices]);

  const openHosts = useCallback(() => {
    setManageHost(null);
    setHostsOpen(true);
  }, []);

  const openManageHost = useCallback((device: PairedDevice) => {
    setManageHost(device);
    setHostsOpen(true);
  }, []);

  const openAccount = useCallback(() => setAccountOpen(true), []);
  const closeSearch = useCallback(() => setSearchingCore(null), []);
  const openSearchForActive = useCallback(() => {
    if (activeCore) setSearchingCore(activeCore);
  }, [activeCore]);

  const startNewChatInAll = useCallback(() => {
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
  }, [fullAccessDevices]);

  if (devices.length === 0) {
    return <EmptyHome unpaired={unpaired} loaded={loaded} problem={problem} />;
  }

  const singleHost = devices.length === 1;
  const activeDevice = activeCore ? devices.find((device) => device.core === activeCore) : undefined;
  const shellPalette = activeCore ? activePalette : colors;

  return (
    <>
      {singleHost && activeCore ? (
        <ScopedHostHome
          core={activeCore}
          devices={devices}
          accountHosts={accountHosts}
          selectedCore={activeCore}
          watching={focused}
          active={focused}
          onSelect={selectCore}
          onOpenHosts={openHosts}
          onManageHost={openManageHost}
          onOpenAccount={openAccount}
        />
      ) : (
        <Screen style={{ backgroundColor: shellPalette.ground }}>
          <StatusBar style={activeCore && isLight(shellPalette) ? 'dark' : 'light'} />
          <PaletteProvider value={shellPalette}>
            <View style={styles.nav}>
              <Text style={[styles.title, { color: shellPalette.ink }]} accessibilityRole="header">
                {t('Home')}
              </Text>
              <View style={styles.navEnd}>
                {activeCore ? (
                  <SelectedHostNavActions
                    core={activeCore}
                    device={activeDevice}
                    watching={focused}
                    searching={searchingCore === activeCore}
                    onSearch={openSearchForActive}
                  />
                ) : fullAccessDevices.length > 0 ? (
                  <Pressable
                    onPress={startNewChatInAll}
                    hitSlop={6}
                    style={({ pressed }) => [styles.navButton, pressed && { opacity: 0.6 }]}
                    accessibilityRole="button"
                    accessibilityLabel={t('New chat')}>
                    <Icon name="IconPlus" size={20} color={shellPalette.ink} />
                  </Pressable>
                ) : null}
                <Pressable onPress={openAccount} accessibilityRole="button" accessibilityLabel={t('Account')} style={styles.account}>
                  <Avatar size={28} />
                </Pressable>
              </View>
            </View>
            <HostSwitcher
              devices={devices}
              accountHosts={accountHosts}
              selectedCore={activeCore}
              watching={focused}
              onSelect={selectCore}
              onOpenHosts={openHosts}
              onManageHost={openManageHost}
            />
          </PaletteProvider>
          <View style={styles.panes}>
            <StackedPane active={activeCore === null}>
              <UnifiedHome
                devices={devices}
                accountHosts={accountHosts}
                unpaired={unpaired}
                watching={focused}
                active={focused && activeCore === null}
              />
            </StackedPane>
            {keptCores.map((core) => (
              <StackedPane key={core} active={activeCore === core}>
                <KeptHostPane
                  core={core}
                  active={focused && activeCore === core}
                  watching={focused}
                  searching={searchingCore === core}
                  onCloseSearch={closeSearch}
                />
              </StackedPane>
            ))}
          </View>
        </Screen>
      )}
      <HostsSheet
        visible={hostsOpen}
        devices={devices}
        selectedCore={activeCore}
        initialHost={manageHost}
        onSelect={selectCore}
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
    panes: { flex: 1, position: 'relative' },
  });
};
