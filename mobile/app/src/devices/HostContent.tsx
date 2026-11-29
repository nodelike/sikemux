import { memo, startTransition, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Animated, Platform, Pressable, RefreshControl, ScrollView, StyleSheet, Text, View } from 'react-native';
import MaskedView from '@react-native-masked-view/masked-view';
import Svg, { Defs, LinearGradient, Rect, Stop } from 'react-native-svg';

import type { ProjectInfo } from '@shared/wire.generated';
import { CALLS } from '@shared/calls/words';
import type { Snapshot } from '@/core/protocol';
import { CallsTab } from '@/calls/CallsTab';
import { openCalls } from '@/calls/hostCalls';
import { Dot, Working } from '@/devices/AgentMarks';
import { AgentFace } from '@/devices/Buddy';
import { ChatSearch } from '@/devices/ChatSearch';
import { Agents, type Tab } from '@/devices/DeviceAgents';
import { Terminals } from '@/devices/DeviceTerminals';
import { useForget } from '@/devices/ForgetSheet';
import { retry, updatePairedOptimistic, useDevices, useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { NeedsYouChip, NeedsYouMarks, useNeedsYou } from '@/devices/NeedsYou';
import { channelLabel, deviceKind, deviceName, type PairedDevice } from '@/devices/paired';
import { ProjectSheet } from '@/devices/ProjectSheet';
import { summary } from '@/devices/status';
import { projectOf } from '@/devices/words';
import { useT } from '@/i18n';
import { PagesTab } from '@/pages/PagesTab';
import { noteOpenProject } from '@/stash/chats';
import { Button } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { AgentIcon, Icon } from '@/ui/Icon';
import { useDeferredActive, useLatestWhileActive, useScrollPause } from '@/ui/motion';
import { Prompt } from '@/ui/prompt';
import { useBottomGap } from '@/ui/screen';
import { StackedPane } from '@/ui/StackedPane';
import { fonts, isLight, type Palette, translucent, typeFor, useColors, useStyles, useType } from '@/ui/theme';

/** What runs in a project, as its row in the project sheet shows it. */
export function ProjectTail({ snapshot, project }: { snapshot: Snapshot; project: ProjectInfo }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const chats = snapshot.chats.filter((chat) => projectOf(snapshot, chat.agentId) === project.id);
  const terminals = snapshot.sessions.filter((session) => session.project === project.id && session.running).length;
  const turnOf = (agentId: string) => snapshot.inbox.agents.find((agent) => agent.agentId === agentId)?.turn;
  if (!chats.length && !terminals) return null;
  return (
    <View style={styles.tail}>
      {project.standing === 'needsYou' ? <Dot color={colors.warn} size={7} /> : null}
      {chats.length ? (
        <View style={styles.faces}>
          {chats.slice(0, 3).map((chat, index) => (
            <View key={chat.agentId} style={[styles.face, index > 0 && { marginLeft: -4 }]}>
              <AgentFace agentId={chat.agentId} provider={chat.provider} turn={turnOf(chat.agentId)} size={16} />
            </View>
          ))}
        </View>
      ) : (
        <View style={styles.termCount}>
          <Icon name="IconCommand" size={13} color={colors.tertiary} />
          <Text style={type.meta}>{terminals}</Text>
        </View>
      )}
    </View>
  );
}

/** A downward chevron, as a picker's trigger shows it. */
export function Chevron({ size }: { size: number }) {
  const colors = useColors();
  return (
    <View style={{ transform: [{ rotate: '90deg' }] }}>
      <Icon name="IconChevron" size={size} color={colors.tertiary} />
    </View>
  );
}

/**
 * The host in the bar: its name and whether it is online, and once the big title has scrolled under the bar, the
 * project after it, which still opens the picker.
 */
export function HostTitle({
  name,
  online,
  project,
  shown,
  onPick,
}: {
  name: string;
  online: boolean;
  project?: string;
  shown?: Animated.AnimatedInterpolation<number>;
  onPick?: () => void;
}) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.hostTitle}>
      <Text style={styles.hostName} numberOfLines={1}>
        {name}
      </Text>
      <View style={online ? styles.online : styles.offline} accessibilityLabel={online ? t('Online') : t('Offline')} />
      {project && shown ? (
        <Animated.View style={[styles.barProjectWrap, { opacity: shown }]}>
          <Pressable
            onPress={onPick}
            disabled={!onPick}
            hitSlop={8}
            style={styles.barProject}
            accessibilityRole="button"
            accessibilityLabel={t('Project, {project}', { project })}>
            <Text style={styles.slash}>/</Text>
            <Text style={styles.hostName} numberOfLines={1}>
              {project}
            </Text>
            {onPick ? <Chevron size={12} /> : null}
          </Pressable>
        </Animated.View>
      ) : null}
    </View>
  );
}

const ProjectHead = memo(function ProjectHead({
  title,
  line,
  provider,
  onPick,
}: {
  title: string;
  line: string;
  provider?: string;
  onPick?: () => void;
}) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={[styles.head, styles.projectHead]}>
      <Pressable
        onPress={onPick}
        disabled={!onPick}
        style={({ pressed }) => [styles.projectTitle, pressed && { opacity: 0.6 }]}
        accessibilityRole="button"
        accessibilityLabel={t('Project, {project}', { project: title })}>
        <Text style={[styles.name, styles.projectName]} numberOfLines={1} maxFontSizeMultiplier={1.4}>
          {title}
        </Text>
        {provider ? <AgentIcon provider={provider} size={18} /> : null}
        {onPick ? <Chevron size={16} /> : null}
      </Pressable>
      <Text style={styles.whereText} numberOfLines={1}>
        {line}
      </Text>
    </View>
  );
});

function HostHead({ name, line, online }: { name: string; line: string; online: boolean }) {
  const styles = useStyles(makeStyles);
  return (
    <View style={styles.head}>
      <View style={styles.where}>
        <View style={online ? styles.online : styles.offline} />
        <Text style={styles.whereText} numberOfLines={1}>
          {line}
        </Text>
      </View>
      <Text style={styles.name} numberOfLines={1} maxFontSizeMultiplier={1.4} accessibilityRole="header">
        {name}
      </Text>
    </View>
  );
}

const FADE = 22;

function UnderBar({ height, open, bottom }: { height: number; open: Animated.AnimatedInterpolation<number>; bottom: number }) {
  return (
    <View style={{ flex: 1 }}>
      <View style={{ height }} />
      <Svg width="100%" height={FADE}>
        <Defs>
          <LinearGradient id="under-bar" x1="0" y1="0" x2="0" y2="1">
            <Stop offset="0" stopColor="#000" stopOpacity={0} />
            <Stop offset="1" stopColor="#000" stopOpacity={1} />
          </LinearGradient>
        </Defs>
        <Rect x="0" y="0" width="100%" height="100%" fill="url(#under-bar)" />
      </Svg>
      <View style={{ flex: 1, backgroundColor: '#000' }} />
      <Svg width="100%" height={bottom}>
        <Defs>
          <LinearGradient id="over-home" x1="0" y1="0" x2="0" y2="1">
            <Stop offset="0" stopColor="#000" stopOpacity={1} />
            <Stop offset="1" stopColor="#000" stopOpacity={0} />
          </LinearGradient>
        </Defs>
        <Rect x="0" y="0" width="100%" height="100%" fill="url(#over-home)" />
      </Svg>
      <Animated.View style={{ position: 'absolute', top: 0, left: 0, right: 0, bottom, backgroundColor: '#000', opacity: open }} />
    </View>
  );
}

const TABS: { tab: Tab; label: string; icon: 'IconAgent' | 'IconTerminal' | 'IconMessage' | 'IconPresentation'; tint: keyof Palette }[] = [
  { tab: 'agents', label: 'Agents', icon: 'IconAgent', tint: 'accent' },
  { tab: 'terminals', label: 'Terminals', icon: 'IconTerminal', tint: 'warn' },
  { tab: 'calls', label: CALLS, icon: 'IconMessage', tint: 'warn' },
  { tab: 'pages', label: 'Artifacts', icon: 'IconPresentation', tint: 'live' },
];

/** Agents, Terminals, Calls and Artifacts as one segmented control, each with its icon in its own colour. */
export const HostTabs = memo(function HostTabs({ tab, calling, onSwitch }: { tab: Tab; calling: number; onSwitch: (tab: Tab) => void }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.tabs} accessibilityRole="tablist">
      {TABS.map((item) => {
        const on = item.tab === tab;
        return (
          <Pressable
            key={item.tab}
            onPress={() => onSwitch(item.tab)}
            style={[styles.tab, on && styles.tabOn]}
            accessibilityRole="tab"
            accessibilityLabel={t(item.label)}
            accessibilityState={{ selected: on }}>
            <Icon name={item.icon} size={14} color={colors[item.tint] as string} />
            <Text style={[styles.tabText, on && { color: colors.ink }]} numberOfLines={1}>
              {t(item.label)}
            </Text>
            {item.tab === 'calls' && calling ? (
              <View style={styles.count}>
                <Text style={styles.countText} maxFontSizeMultiplier={1.3}>
                  {calling}
                </Text>
              </View>
            ) : null}
          </Pressable>
        );
      })}
    </View>
  );
});

function Unpaired({ device }: { device?: PairedDevice }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const { forgetting, problem, leave } = useForget(device);
  return (
    <Prompt icon="IconUnlink" title={t('This host no longer knows this phone')} fill>
      {problem ? <Text style={styles.problem}>{problem}</Text> : null}
      <Button
        kind="danger"
        icon="IconTrash"
        title={forgetting ? t('Forgetting…') : t('Forget this host')}
        onPress={() => void leave()}
        disabled={forgetting || !device}
        style={styles.retry}
      />
    </Prompt>
  );
}

const PREWARM_HOST_TABS: readonly Tab[] = ['agents', 'terminals', 'calls', 'pages'];

/**
 * Shared single-host body rendered both on Home (for 1 paired host or a selected host pill) and on the `/device/[core]`
 * deep-link route.
 */
export function HostBody({
  core,
  linkedTab,
  searching,
  onCloseSearch,
  picking,
  onOpenPick,
  onClosePick,
  scrolled: externalScrolled,
  onHeadHeight,
  active = true,
  watching = true,
}: {
  core: string;
  linkedTab?: Tab;
  searching: boolean;
  onCloseSearch: () => void;
  picking: boolean;
  onOpenPick: () => void;
  onClosePick: () => void;
  scrolled?: Animated.Value;
  onHeadHeight?: (height: number) => void;
  active?: boolean;
  watching?: boolean;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const liveActive = useDeferredActive(active);
  const { devices } = useDevices();
  const device = devices.find((known) => known.core === core);
  const live = useLive(core, watching, !liveActive);
  const status = useHostStatus(core, watching, !liveActive);
  const quietReconnect = useQuietReconnect(core, !liveActive);
  const showOnline = status.online || (status.stale && quietReconnect);
  const scrollPause = useScrollPause();
  const initialTab: Tab = linkedTab === 'terminals' || linkedTab === 'calls' || linkedTab === 'pages' ? linkedTab : 'agents';
  const [tab, setTab] = useState<Tab>(initialTab);
  const [visitedTabs, setVisitedTabs] = useState<Record<Tab, boolean>>(() => ({
    agents: initialTab === 'agents',
    terminals: initialTab === 'terminals',
    calls: initialTab === 'calls',
    pages: initialTab === 'pages',
  }));
  const [followedLink, setFollowedLink] = useState(linkedTab);
  if (linkedTab !== followedLink) {
    setFollowedLink(linkedTab);
    if (linkedTab === 'agents' || linkedTab === 'terminals' || linkedTab === 'calls' || linkedTab === 'pages') {
      setTab(linkedTab);
      if (!visitedTabs[linkedTab]) setVisitedTabs((prev) => ({ ...prev, [linkedTab]: true }));
    }
  }
  const [pagesRefresh, setPagesRefresh] = useState(0);
  const [pagesRefreshing, setPagesRefreshing] = useState(false);

  // Quietly pre-mount sibling tabs during idle frames after this host becomes active.
  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    PREWARM_HOST_TABS.forEach((next, index) => {
      const timer = setTimeout(
        () => {
          if (cancelled) return;
          startTransition(() => {
            setVisitedTabs((prev) => (prev[next] ? prev : { ...prev, [next]: true }));
          });
        },
        280 + index * 160,
      );
      timers.push(timer);
    });
    return () => {
      cancelled = true;
      timers.forEach(clearTimeout);
    };
  }, [active]);

  const behind = status.outdated;
  const away = live.status === 'closed' || !!status.problem;
  const unreachable =
    behind === 'host'
      ? { title: t('This host needs a newer Sikemux') }
      : behind === 'phone'
        ? { title: t('Update this app'), body: t('This host runs a newer Sikemux.') }
        : { title: t("Can't reach this host"), body: t('It may be asleep, offline, or have remote access turned off.') };
  const snapshot = live.snapshot;
  const shownFacts =
    showOnline && !status.online && snapshot
      ? [channelLabel(device?.channel), summary(snapshot, t)].filter(Boolean).join(' · ')
      : status.facts;
  const bottom = useBottomGap();
  const scope = snapshot?.workspace.projects.find((project) => project.id === device?.project);
  const calling = scope ? (scope.calls ?? 0) : openCalls(snapshot).length;
  const [filter, setFilter] = useState('all');
  const providers = useMemo(
    () => [
      ...new Set([
        ...(snapshot?.chats.filter((chat) => !scope || projectOf(snapshot, chat.agentId) === scope.id).map((chat) => chat.provider) ?? []),
        ...(snapshot?.recent.filter((chat) => !scope || chat.project === scope.id).map((chat) => chat.provider) ?? []),
      ]),
    ],
    [snapshot, scope],
  );
  const provider = providers.includes(filter) ? filter : 'all';
  const filtering = tab === 'agents' && providers.length > 1;
  const scopeTo = useCallback(
    (project: string | null) => {
      onClosePick();
      if (project) noteOpenProject(core, project);
      updatePairedOptimistic(core, { project: project ?? undefined }).catch((error: unknown) =>
        console.warn('sikemux: could not keep the project this host shows', error),
      );
    },
    [core, onClosePick],
  );
  const [scrolledByTab] = useState<Record<Tab, Animated.Value>>(() => ({
    agents: externalScrolled ?? new Animated.Value(0),
    terminals: new Animated.Value(0),
    calls: new Animated.Value(0),
    pages: new Animated.Value(0),
  }));
  const scrolled = scrolledByTab[tab];
  const [headHeight, setHeadHeight] = useState(0);
  const [barHeight, setBarHeight] = useState(34);
  const unpinned = scrolled.interpolate({
    inputRange: [headHeight - barHeight - FADE, headHeight],
    outputRange: [1, 0],
    extrapolate: 'clamp',
  });
  const pinnedOverlay = scrolled.interpolate({
    inputRange: [headHeight - barHeight - FADE, headHeight],
    outputRange: [0, 1],
    extrapolate: 'clamp',
  });
  const barTop = scrolled.interpolate({
    inputRange: [-1000, 0, headHeight],
    outputRange: [headHeight + 1000, headHeight, 0],
    extrapolateRight: 'clamp',
  });
  const list = useRef<ScrollView>(null);
  const [listHeight, setListHeight] = useState(0);
  const content = useRef<View>(null);
  const listTop = useCallback((at: number) => Math.max(0, headHeight - at) + barHeight, [headHeight, barHeight]);
  const needs = useNeedsYou(list, content, scrolledByTab.agents, listTop, listHeight - bottom - 24);
  const hostName = device ? deviceName(device, t) : t('Host');
  const projectLabel = scope?.name ?? t('All projects');
  const pickable = !!snapshot && !status.unpaired && (snapshot.workspace.projects.length > 0 || providers.length > 1);
  const switchTo = useCallback((next: Tab) => {
    setTab((current) => {
      if (next !== current) haptics.select();
      return next;
    });
    startTransition(() => {
      setVisitedTabs((prev) => (prev[next] ? prev : { ...prev, [next]: true }));
    });
  }, []);
  const handleHeadLayout = useCallback(
    (height: number) => {
      setHeadHeight((prev) => (prev === height ? prev : height));
      onHeadHeight?.(height);
    },
    [onHeadHeight],
  );
  const pagesRefreshControl = useMemo(
    () => (
      <RefreshControl
        refreshing={pagesRefreshing}
        onRefresh={() => setPagesRefresh((count) => count + 1)}
        tintColor={colors.accent}
        colors={[colors.accent]}
        progressBackgroundColor={colors.raised}
      />
    ),
    [pagesRefreshing, colors.accent, colors.raised],
  );
  const scrollPaddingStyle = useMemo(() => ({ paddingBottom: bottom + 24 }), [bottom]);
  const onScrollByTab = useMemo(
    () => ({
      agents: Animated.event([{ nativeEvent: { contentOffset: { y: scrolledByTab.agents } } }], { useNativeDriver: true }),
      terminals: Animated.event([{ nativeEvent: { contentOffset: { y: scrolledByTab.terminals } } }], { useNativeDriver: true }),
      calls: Animated.event([{ nativeEvent: { contentOffset: { y: scrolledByTab.calls } } }], { useNativeDriver: true }),
      pages: Animated.event([{ nativeEvent: { contentOffset: { y: scrolledByTab.pages } } }], { useNativeDriver: true }),
    }),
    [scrolledByTab],
  );

  const agentsTabActive = useDeferredActive(liveActive && tab === 'agents');
  const terminalsTabActive = useDeferredActive(liveActive && tab === 'terminals');
  const callsTabActive = useDeferredActive(liveActive && tab === 'calls');
  const pagesTabActive = useDeferredActive(liveActive && tab === 'pages');
  const keptAgentsSnapshot = useLatestWhileActive(snapshot, agentsTabActive);
  const keptTerminalsSnapshot = useLatestWhileActive(snapshot, terminalsTabActive);
  const keptCallsSnapshot = useLatestWhileActive(snapshot, callsTabActive);
  const keptPagesSnapshot = useLatestWhileActive(snapshot, pagesTabActive);

  if (status.unpaired) {
    return (
      <>
        <HostHead name={hostName} line={status.line} online={status.online} />
        <Unpaired device={device} />
      </>
    );
  }

  if (away && !snapshot) {
    return (
      <>
        <HostHead name={hostName} line={status.line} online={status.online} />
        <Prompt icon={behind ? 'IconDownload' : deviceKind(device?.model)} title={unreachable.title} detail={unreachable.body} fill>
          {behind ? null : (
            <>
              <View style={styles.trying}>
                <Working />
                <Text style={type.meta}>{t('Trying again')}</Text>
              </View>
              <Button
                title={t('Try now')}
                onPress={() => {
                  haptics.tap();
                  retry(core);
                }}
                style={styles.retry}
              />
            </>
          )}
        </Prompt>
      </>
    );
  }

  if (snapshot && searching) {
    return (
      <ChatSearch
        core={core}
        snapshot={snapshot}
        scope={scope}
        full={device?.access === 'full'}
        hostName={hostName}
        bottom={bottom}
        onClose={onCloseSearch}
      />
    );
  }

  if (!snapshot) {
    return (
      <>
        <HostHead name={hostName} line={status.line} online={status.online} />
        <View style={styles.away}>
          <View style={styles.trying}>
            <Working />
          </View>
        </View>
      </>
    );
  }

  const renderTabScroll = (which: Exclude<Tab, 'agents'>, children: ReactNode, refresh?: ReactNode) => (
    <StackedPane active={active && tab === which}>
      <Animated.ScrollView
        {...scrollPause}
        showsVerticalScrollIndicator={false}
        onScroll={onScrollByTab[which]}
        scrollEventThrottle={16}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        refreshControl={refresh as never}
        style={showOnline ? undefined : styles.stale}
        accessibilityHint={showOnline ? undefined : t('Out of date until the host answers again')}
        contentContainerStyle={scrollPaddingStyle}>
        <View collapsable={false}>
          <ProjectHead title={projectLabel} line={shownFacts} onPick={pickable ? onOpenPick : undefined} />
          <View style={{ height: barHeight }} />
          <View style={styles.body}>{children}</View>
        </View>
      </Animated.ScrollView>
    </StackedPane>
  );

  const agentsSnapshot = keptAgentsSnapshot ?? snapshot;
  const terminalsSnapshot = keptTerminalsSnapshot ?? snapshot;
  const callsSnapshot = keptCallsSnapshot ?? snapshot;
  const pagesSnapshot = keptPagesSnapshot ?? snapshot;

  const scrollContent = (
    <View style={styles.panes}>
      {visitedTabs.agents ? (
        <StackedPane active={active && tab === 'agents'}>
          <Animated.ScrollView
            ref={list}
            {...scrollPause}
            showsVerticalScrollIndicator={false}
            onScroll={onScrollByTab.agents}
            scrollEventThrottle={16}
            keyboardShouldPersistTaps="handled"
            keyboardDismissMode="on-drag"
            style={showOnline ? undefined : styles.stale}
            accessibilityHint={showOnline ? undefined : t('Out of date until the host answers again')}
            contentContainerStyle={scrollPaddingStyle}>
            <View ref={content} collapsable={false}>
              <View onLayout={(event) => handleHeadLayout(event.nativeEvent.layout.height)}>
                <ProjectHead
                  title={projectLabel}
                  line={shownFacts}
                  provider={providers.length > 1 && provider !== 'all' ? provider : undefined}
                  onPick={pickable ? onOpenPick : undefined}
                />
              </View>
              <View style={{ height: barHeight }} />
              <View style={styles.body}>
                <NeedsYouMarks value={needs.marks}>
                  <Agents
                    core={core}
                    snapshot={agentsSnapshot}
                    scope={scope}
                    provider={provider}
                    full={device?.access === 'full'}
                    hostName={hostName}
                    onTab={switchTo}
                  />
                </NeedsYouMarks>
              </View>
            </View>
          </Animated.ScrollView>
        </StackedPane>
      ) : null}
      {visitedTabs.terminals ? renderTabScroll('terminals', <Terminals snapshot={terminalsSnapshot} scope={scope} />) : null}
      {visitedTabs.calls ? renderTabScroll('calls', <CallsTab core={core} snapshot={callsSnapshot} scope={scope} />) : null}
      {visitedTabs.pages
        ? renderTabScroll(
            'pages',
            <PagesTab
              core={core}
              snapshot={pagesSnapshot}
              scope={scope}
              refreshSignal={pagesRefresh}
              onRefreshingChange={setPagesRefreshing}
              active={pagesTabActive}
            />,
            pagesRefreshControl,
          )
        : null}
    </View>
  );

  return (
    <>
      <View style={styles.list} onLayout={(event) => setListHeight(event.nativeEvent.layout.height)}>
        {Platform.OS === 'android' ? (
          <>
            {scrollContent}
            <Animated.View pointerEvents="none" style={[styles.topFade, { height: barHeight + FADE, opacity: pinnedOverlay }]}>
              <View style={{ height: barHeight, backgroundColor: colors.ground }} />
              <Svg width="100%" height={FADE}>
                <Defs>
                  <LinearGradient id="android-under-bar" x1="0" y1="0" x2="0" y2="1">
                    <Stop offset="0" stopColor={colors.ground} stopOpacity={1} />
                    <Stop offset="1" stopColor={colors.ground} stopOpacity={0} />
                  </LinearGradient>
                </Defs>
                <Rect x="0" y="0" width="100%" height="100%" fill="url(#android-under-bar)" />
              </Svg>
            </Animated.View>
          </>
        ) : (
          <MaskedView style={styles.list} maskElement={<UnderBar height={barHeight} open={unpinned} bottom={bottom + 24} />}>
            {scrollContent}
          </MaskedView>
        )}
        <Animated.View
          onLayout={(event) => setBarHeight(event.nativeEvent.layout.height)}
          style={[styles.barFloat, { transform: [{ translateY: barTop }] }]}>
          <View style={styles.bar}>
            <HostTabs tab={tab} calling={calling} onSwitch={switchTo} />
          </View>
        </Animated.View>
        {tab === 'agents' ? (
          <>
            <NeedsYouChip
              up
              count={needs.unseen.above.length}
              onPress={needs.onAbove}
              style={{ top: barHeight + 6, transform: [{ translateY: barTop }] }}
            />
            <NeedsYouChip up={false} count={needs.unseen.below.length} onPress={needs.onBelow} style={{ bottom: bottom + 8 }} />
          </>
        ) : null}
      </View>
      <ProjectSheet
        visible={picking}
        onClose={onClosePick}
        device={device ? deviceName(device, t) : undefined}
        projects={snapshot.workspace.projects}
        chosen={scope?.id ?? null}
        onChoose={scopeTo}
        all={summary(snapshot, t)}
        tail={(project) => <ProjectTail snapshot={snapshot} project={project} />}
        providers={filtering ? { offered: providers, chosen: provider, onChoose: setFilter } : undefined}
      />
    </>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    head: { paddingHorizontal: 18, paddingTop: 10, paddingBottom: 16 },
    where: { flexDirection: 'row', alignItems: 'center', gap: 8 },
    whereText: { flexShrink: 1, fontFamily: fonts.ui, fontSize: 13, color: translucent(colors.ink, 0.72) },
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
    name: {
      marginTop: 4,
      fontFamily: fonts.uiSemibold,
      fontSize: 32,
      letterSpacing: -1.12,
      color: colors.ink,
      textShadowColor: isLight(colors) ? 'transparent' : 'rgba(0, 0, 0, 0.65)',
      textShadowOffset: { width: 0, height: 2 },
      textShadowRadius: 18,
    },
    bar: { paddingHorizontal: 16, paddingTop: 4, paddingBottom: 10 },
    list: { flex: 1 },
    barFloat: { position: 'absolute', top: 0, left: 0, right: 0 },
    hostTitle: { flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6 },
    hostName: { flexShrink: 1, fontFamily: fonts.uiSemibold, fontSize: 17, letterSpacing: -0.3, color: colors.ink },
    barProjectWrap: { flexShrink: 1, minWidth: 0 },
    barProject: { flexDirection: 'row', alignItems: 'center', gap: 5, minHeight: 44 },
    slash: { fontFamily: fonts.ui, fontSize: 17, color: colors.tertiary },
    projectHead: { paddingTop: 4 },
    projectTitle: { flexDirection: 'row', alignItems: 'center', gap: 8, alignSelf: 'flex-start', marginBottom: 4 },
    projectName: { marginTop: 0, flexShrink: 1 },
    tabs: {
      flexDirection: 'row',
      gap: 2,
      padding: 3,
      borderRadius: 12,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: translucent(colors.raised, 0.86),
    },
    tab: {
      flex: 1,
      minHeight: 34,
      flexDirection: 'row',
      alignItems: 'center',
      justifyContent: 'center',
      gap: 4,
      paddingHorizontal: 4,
      borderRadius: 9,
    },
    tabOn: { backgroundColor: colors.active },
    tabText: { flexShrink: 1, fontFamily: fonts.uiSemibold, fontSize: 12.5, letterSpacing: -0.15, color: colors.secondary },
    count: {
      minWidth: 16,
      minHeight: 16,
      borderRadius: 8,
      paddingHorizontal: 6,
      backgroundColor: colors.ink,
      alignItems: 'center',
      justifyContent: 'center',
    },
    countText: { fontFamily: fonts.uiSemibold, fontSize: 11, color: colors.ground },
    body: { paddingHorizontal: 16 },
    panes: { flex: 1, position: 'relative' },
    topFade: { position: 'absolute', top: 0, left: 0, right: 0 },
    tail: { flexDirection: 'row', alignItems: 'center', gap: 8 },
    faces: { flexDirection: 'row' },
    face: { width: 16, height: 16, alignItems: 'center', justifyContent: 'center' },
    termCount: { flexDirection: 'row', alignItems: 'center', gap: 4 },
    away: { flex: 1, justifyContent: 'center', paddingHorizontal: 32, paddingBottom: 120 },
    trying: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, marginTop: 16 },
    retry: { marginTop: 24, alignSelf: 'stretch' },
    stale: { opacity: 0.5 },
    problem: { ...type.meta, color: colors.danger, textAlign: 'center', marginTop: 12 },
  });
};
