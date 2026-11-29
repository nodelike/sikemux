import { memo, startTransition, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { LayoutAnimation, Pressable, RefreshControl, ScrollView, StyleSheet, Text, TextInput, View } from 'react-native';
import { FlashList } from '@shopify/flash-list';
import { router, useIsFocused } from 'expo-router';
import type { Device } from '@sikemux/protocol';

import { agentLabel } from '@shared/agents/catalog';
import { headline, NO_CALLS } from '@shared/calls/words';
import { formatAge } from '@shared/lib/format';
import type { AgentShown, PersonCall, ProjectInfo, RecentInfo, SessionInfo } from '@shared/wire.generated';
import { retryHosts } from '@/account/session';
import { AskerMark } from '@/calls/AskerMark';
import { ChiefRow } from '@/calls/ChiefRow';
import { openCalls } from '@/calls/hostCalls';
import { problem as problemOf } from '@/core/problem';
import type { Snapshot } from '@/core/protocol';
import { Dot, Working } from '@/devices/AgentMarks';
import { TreeLines, teamFold } from '@/devices/AgentTree';
import { AwayNote, AwaySheet } from '@/devices/AwaySheet';
import { FacesContext, type Faces } from '@/devices/Buddy';
import { CrewContext, crewOf, type Crew } from '@/devices/Crew';
import { ChatRow, TerminalAgentRow, type Tab } from '@/devices/DeviceAgents';
import { toggleFolded, useFolded, useFoldedKeys } from '@/devices/folded';
import { HostTabs } from '@/devices/HostContent';
import { AccountHostCard, HostTag } from '@/devices/HostOnboarding';
import { connectionOf, isQuietReconnect, reloadDevices, retry, useAllLive, type Live } from '@/devices/hub';
import { deviceName, type PairedDevice } from '@/devices/paired';
import { WorkerRow } from '@/devices/RemoteWorker';
import { hostStatus } from '@/devices/status';
import { tree, type Placed } from '@/devices/tree';
import { buildUnifiedTeams, byStarter, keptStillTeams, type UnifiedHostRef, type UnifiedItem } from '@/devices/unifiedTree';
import { useT } from '@/i18n';
import { useMultiHostPagesList, type ListedPage } from '@/pages/api';
import { expiryShort, projectNameOf } from '@/pages/life';
import { haptics } from '@/ui/haptics';
import { AgentIcon, Icon } from '@/ui/Icon';
import { Row, Rows, SectionLabel } from '@/ui/list';
import { useAnimating, useDeferredActive, useLatestWhileActive, useMinute } from '@/ui/motion';
import { EmptyState } from '@/ui/prompt';
import { useBottomGap } from '@/ui/screen';
import { StackedPane } from '@/ui/StackedPane';
import { fonts, keyboardFor, type Palette, typeFor, useColors, useStyles, useType } from '@/ui/theme';

type HostData = UnifiedHostRef & {
  device: PairedDevice;
  live: Live;
  online: boolean;
  connecting: boolean;
  statusLine: string;
};

type HostScope = { faces?: Faces; crew: Crew };
const EMPTY_SCOPE: HostScope = { faces: undefined, crew: [] };
const hostScopeCache = new WeakMap<Snapshot, HostScope>();

function scopeForSnapshot(snapshot: Snapshot | undefined): HostScope {
  if (!snapshot) return EMPTY_SCOPE;
  const hit = hostScopeCache.get(snapshot);
  if (hit) return hit;
  const agents = snapshot.workspace.agents;
  const style = snapshot.faceStyle;
  const faces: Faces | undefined =
    agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined;
  const scope: HostScope = { faces, crew: crewOf(snapshot) };
  hostScopeCache.set(snapshot, scope);
  return scope;
}

const RECENT_SHOWN = 10;
const leafOf = (item: UnifiedItem<HostData>) => item;
const PREWARM_TABS: readonly Tab[] = ['terminals', 'calls', 'pages'];

function HostRowScope({ snapshot, children }: { snapshot?: Snapshot; children: ReactNode }) {
  const scope = scopeForSnapshot(snapshot);
  return (
    <FacesContext.Provider value={scope.faces}>
      <CrewContext value={scope.crew}>{children}</CrewContext>
    </FacesContext.Provider>
  );
}

type AgentListItem =
  | { type: 'unpaired'; key: string; host: Device }
  | { type: 'awayNote'; key: string }
  | {
      type: 'chief';
      key: string;
      host: HostData;
      project: ProjectInfo;
      chief?: AgentShown;
      open: boolean;
      foldId?: string;
      foldCount?: number;
      foldOpen: boolean;
      teamNeedsYou: boolean;
      first: boolean;
    }
  | {
      type: 'tree';
      key: string;
      placed: Placed<UnifiedItem<HostData>>;
      folds: boolean;
      teamHostCore?: string;
      first: boolean;
    }
  | { type: 'snoozedHeader'; key: string; count: number; folded: boolean }
  | { type: 'recentHeader'; key: string }
  | { type: 'recent'; key: string; host: HostData; chat: RecentInfo; projectName?: string }
  | { type: 'moreRecent'; key: string; remaining: number }
  | { type: 'resumeNote'; key: string; note: { text: string; failed: boolean } }
  | { type: 'uncached'; key: string; host: HostData }
  | { type: 'empty'; key: string };

/**
 * Unified cross-device Home ("All" mode when 2+ hosts are paired): draws the desktop tab rail's All Projects tree
 * across every paired host (folded projects ranked by standing, @Chief headers with host badges, collapsible
 * parent-child agent trees, snoozed, and recent), plus Terminals, open Asks, and Artifacts.
 */
export const UnifiedHome = memo(function UnifiedHome({
  devices,
  accountHosts,
  unpaired,
  watching,
  active = true,
}: {
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  unpaired: readonly Device[];
  watching: boolean;
  active?: boolean;
}) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const bottom = useBottomGap();
  const liveActive = useDeferredActive(active);
  const cores = useMemo(() => devices.map((device) => device.core), [devices]);
  const lives = useAllLive(cores, watching, !liveActive);

  const [tab, setTab] = useState<Tab>('agents');
  const [visitedTabs, setVisitedTabs] = useState<Record<Tab, boolean>>({
    agents: true,
    terminals: false,
    calls: false,
    pages: false,
  });
  const [refreshing, setRefreshing] = useState(false);
  const [pagesRefresh, setPagesRefresh] = useState(0);

  // Quietly pre-mount sibling tabs during idle frames after Home paints so even the first tab switch is a 0-mount flip.
  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    PREWARM_TABS.forEach((next, index) => {
      const timer = setTimeout(
        () => {
          if (cancelled) return;
          startTransition(() => {
            setVisitedTabs((prev) => (prev[next] ? prev : { ...prev, [next]: true }));
          });
        },
        280 + index * 180,
      );
      timers.push(timer);
    });
    return () => {
      cancelled = true;
      timers.forEach(clearTimeout);
    };
  }, [active]);

  const hosts: HostData[] = useMemo(
    () =>
      devices.map((device) => {
        const live = lives[device.core] ?? { status: 'connecting' as const };
        const status = hostStatus(live, device, undefined, t);
        const quiet = isQuietReconnect(device.core);
        const showOnline = status.online || (status.stale && quiet);
        const connecting = !showOnline && status.connecting && !status.problem;
        const onAccount = accountHosts.find((host) => host.key === device.core);
        return {
          core: device.core,
          device,
          name: onAccount?.name || deviceName(device, t),
          live,
          snapshot: live.snapshot,
          online: showOnline,
          connecting,
          stale: !showOnline && !!live.snapshot,
          full: device.access === 'full',
          statusLine: status.line,
        };
      }),
    [devices, lives, accountHosts, t],
  );

  const showHostTags = hosts.length > 1;
  const totalOpenCalls = useMemo(() => hosts.reduce((sum, host) => sum + openCalls(host.snapshot).length, 0), [hosts]);

  const switchTo = useCallback((next: Tab) => {
    setTab((current) => {
      if (next !== current) haptics.select();
      return next;
    });
    startTransition(() => {
      setVisitedTabs((prev) => (prev[next] ? prev : { ...prev, [next]: true }));
    });
  }, []);

  const refresh = useCallback(() => {
    setRefreshing(true);
    devices.forEach((device) => retry(device.core));
    retryHosts();
    void reloadDevices().finally(() => setRefreshing(false));
  }, [devices]);

  const refreshPages = useCallback(() => {
    setRefreshing(true);
    devices.forEach((device) => retry(device.core));
    retryHosts();
    setPagesRefresh((n) => n + 1);
    void reloadDevices().finally(() => setRefreshing(false));
  }, [devices]);

  const openTerminals = useCallback(() => switchTo('terminals'), [switchTo]);
  const contentContainerStyle = useMemo(() => [styles.scroll, { paddingBottom: bottom + 24 }], [styles.scroll, bottom]);

  const agentsActive = useDeferredActive(liveActive && tab === 'agents');
  const terminalsActive = useDeferredActive(liveActive && tab === 'terminals');
  const callsActive = useDeferredActive(liveActive && tab === 'calls');
  const pagesActive = useDeferredActive(liveActive && tab === 'pages');

  const agentsHosts = useLatestWhileActive(hosts, agentsActive);
  const terminalsHosts = useLatestWhileActive(hosts, terminalsActive);
  const callsHosts = useLatestWhileActive(hosts, callsActive);
  const pagesHosts = useLatestWhileActive(hosts, pagesActive);

  return (
    <View style={styles.wrap}>
      <View style={styles.tabsBar}>
        <HostTabs tab={tab} calling={totalOpenCalls} onSwitch={switchTo} />
      </View>
      <View style={styles.panes}>
        {visitedTabs.agents ? (
          <StackedPane active={active && tab === 'agents'}>
            <UnifiedAgentsPane
              hosts={agentsHosts}
              unpaired={unpaired}
              showHostTags={showHostTags}
              refreshing={refreshing}
              onRefresh={refresh}
              onOpenTerminals={openTerminals}
              contentContainerStyle={contentContainerStyle}
            />
          </StackedPane>
        ) : null}
        {visitedTabs.terminals ? (
          <StackedPane active={active && tab === 'terminals'}>
            <UnifiedTerminalsPane
              hosts={terminalsHosts}
              showHostTags={showHostTags}
              refreshing={refreshing}
              onRefresh={refresh}
              contentContainerStyle={contentContainerStyle}
            />
          </StackedPane>
        ) : null}
        {visitedTabs.calls ? (
          <StackedPane active={active && tab === 'calls'}>
            <UnifiedCallsPane
              hosts={callsHosts}
              showHostTags={showHostTags}
              refreshing={refreshing}
              onRefresh={refresh}
              contentContainerStyle={contentContainerStyle}
            />
          </StackedPane>
        ) : null}
        {visitedTabs.pages ? (
          <StackedPane active={active && tab === 'pages'}>
            <UnifiedArtifactsPane
              hosts={pagesHosts}
              refreshSignal={pagesRefresh}
              showHostTags={showHostTags}
              active={pagesActive}
              refreshing={refreshing}
              onRefresh={refreshPages}
              contentContainerStyle={contentContainerStyle}
            />
          </StackedPane>
        ) : null}
      </View>
    </View>
  );
});

const UnifiedAgentsPane = memo(function UnifiedAgentsPane({
  hosts,
  unpaired,
  showHostTags,
  refreshing,
  onRefresh,
  onOpenTerminals,
  contentContainerStyle,
}: {
  hosts: HostData[];
  unpaired: readonly Device[];
  showHostTags: boolean;
  refreshing: boolean;
  onRefresh: () => void;
  onOpenTerminals: () => void;
  contentContainerStyle: ReturnType<typeof StyleSheet.flatten> | readonly unknown[];
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const minute = useMinute();
  const now = minute * 60_000;
  const animating = useAnimating();
  const foldedKeys = useFoldedKeys();
  const snoozedFolded = useFolded('snoozed');
  const folded = useMemo(
    () => new Set(foldedKeys.flatMap((key) => (key.startsWith(teamFold('')) ? [key.slice(teamFold('').length)] : []))),
    [foldedKeys],
  );

  const [showAllRecent, setShowAllRecent] = useState(false);
  const [resuming, setResuming] = useState<string>();
  const [resumeNote, setResumeNote] = useState<{ text: string; failed: boolean }>();
  const [snoozing, setSnoozing] = useState<{ core: string; agentId: string }>();

  // Stable per-host onHold callbacks so React.memo(ChatRow / TerminalAgentRow) never busts on re-renders.
  const holdCallbacks = useRef(new Map<string, (shown: AgentShown) => void>());
  const holdFor = useCallback((core: string) => {
    let cb = holdCallbacks.current.get(core);
    if (!cb) {
      cb = (shown: AgentShown) => setSnoozing({ core, agentId: shown.agentId });
      holdCallbacks.current.set(core, cb);
    }
    return cb;
  }, []);

  const resumeRecent = useCallback(
    async (host: HostData, chat: RecentInfo) => {
      const key = `${host.core}:${chat.id}`;
      if (resuming) return;
      if (!host.full) {
        haptics.warning();
        setResumeNote({ text: t('This phone can only watch {host}.', { host: host.name }), failed: false });
        return;
      }
      const connection = connectionOf(host.live);
      if (!connection) {
        haptics.failure();
        setResumeNote({ text: t('Not connected to {host}.', { host: host.name }), failed: true });
        return;
      }
      haptics.tap();
      setResumeNote(undefined);
      setResuming(key);
      try {
        const agentId = await connection.resumeChat(chat.id);
        router.push(`/device/${host.core}/chat/${agentId}`);
      } catch (error) {
        haptics.failure();
        setResumeNote({ text: problemOf(error), failed: true });
      } finally {
        setResuming(undefined);
      }
    },
    [resuming, t],
  );

  const {
    teams: rawTeams,
    snoozed,
    names,
    needingAbove,
    recentItems,
    uncachedHosts,
  } = useMemo(() => {
    const built = buildUnifiedTeams(hosts);
    const recent: { key: string; host: HostData; chat: RecentInfo; projectName?: string }[] = [];
    const uncached: HostData[] = [];

    for (const host of hosts) {
      const snapshot = host.snapshot;
      if (!snapshot) {
        uncached.push(host);
        continue;
      }
      const projectById = new Map(snapshot.workspace.projects.map((project) => [project.id, project.name]));
      for (const chat of snapshot.recent) {
        if (chat.agentId) continue;
        recent.push({
          key: `rec:${host.core}:${chat.id}`,
          host,
          chat,
          projectName: chat.project ? projectById.get(chat.project) : undefined,
        });
      }
    }

    recent.sort((a, b) => Number(b.chat.activeAt) - Number(a.chat.activeAt));
    return { ...built, recentItems: recent, uncachedHosts: uncached };
  }, [hosts]);

  // Freeze team order only when an order shift actually arrives while a finger is down.
  const touchingRef = useRef(false);
  const lastOrderIdsRef = useRef<string[]>([]);
  const [touchOrder, setTouchOrder] = useState<string[]>();
  const rawOrder = rawTeams.map((team) => team.id).join('|');
  useEffect(() => {
    const ids = rawTeams.map((team) => team.id);
    if (touchingRef.current && lastOrderIdsRef.current.length > 0 && lastOrderIdsRef.current.join('|') !== rawOrder) {
      setTouchOrder((current) => current ?? lastOrderIdsRef.current);
    } else if (!touchingRef.current) {
      lastOrderIdsRef.current = ids;
    }
  }, [rawOrder, rawTeams]);

  const teams = useMemo(() => keptStillTeams(rawTeams, touchOrder), [rawTeams, touchOrder]);
  const order = teams.map((team) => team.id).join('|');
  const [shownOrder, setShownOrder] = useState(order);
  if (shownOrder !== order) {
    setShownOrder(order);
    if (animating) LayoutAnimation.configureNext(LayoutAnimation.create(280, 'easeInEaseOut', 'opacity'));
  }

  const snoozingHost = snoozing ? hosts.find((host) => host.core === snoozing.core) : undefined;
  const snoozingShown =
    snoozing && snoozingHost?.snapshot ? snoozingHost.snapshot.inbox.agents.find((agent) => agent.agentId === snoozing.agentId) : undefined;

  const awayPlaced = useMemo(() => tree(snoozed, leafOf, 0, new Set()), [snoozed]);
  const hasTeams = teams.some((team) => team.project || team.items.length > 0);

  const agentRows = useMemo<AgentListItem[]>(() => {
    const rows: AgentListItem[] = [];
    for (const host of unpaired) rows.push({ type: 'unpaired', key: `unpaired:${host.key}`, host });
    rows.push({ type: 'awayNote', key: 'away-note' });

    if (hasTeams) {
      let firstTeamRow = true;
      for (const team of teams) {
        const { led, own } = team.project ? byStarter(team.items) : { led: [], own: team.items };
        const chiefFoldId = team.project ? `chief:${team.project.id}` : undefined;
        const chiefShut = chiefFoldId != null && led.length > 0 && folded.has(chiefFoldId);
        const ledNeedsYou = led.some((item) => item.agent?.group === 'blocked');
        const placed = chiefShut ? [] : tree(led, leafOf, 1, folded);

        if (team.project && team.host && chiefFoldId) {
          rows.push({
            type: 'chief',
            key: `chief:${team.id}`,
            host: team.host,
            project: team.project,
            chief: team.chief,
            open: placed.length > 0,
            foldId: led.length > 0 ? chiefFoldId : undefined,
            foldCount: led.length > 0 ? led.length : undefined,
            foldOpen: !chiefShut,
            teamNeedsYou: chiefShut && ledNeedsYou,
            first: firstTeamRow,
          });
          firstTeamRow = false;
        }
        for (const entry of placed) {
          rows.push({
            type: 'tree',
            key: `t:${entry.item.host.core}:${entry.item.id}`,
            placed: entry,
            folds: true,
            teamHostCore: team.host?.core,
            first: firstTeamRow,
          });
          firstTeamRow = false;
        }
        for (const entry of tree(own, leafOf, 0, folded)) {
          rows.push({
            type: 'tree',
            key: `t:${entry.item.host.core}:${entry.item.id}`,
            placed: entry,
            folds: true,
            teamHostCore: team.host?.core,
            first: firstTeamRow,
          });
          firstTeamRow = false;
        }
      }
    }

    if (awayPlaced.length > 0) {
      rows.push({ type: 'snoozedHeader', key: 'snoozed-header', count: awayPlaced.length, folded: snoozedFolded });
      if (!snoozedFolded) {
        for (const entry of awayPlaced) {
          rows.push({
            type: 'tree',
            key: `s:${entry.item.host.core}:${entry.item.id}`,
            placed: entry,
            folds: false,
            first: false,
          });
        }
      }
    }

    if (recentItems.length > 0) {
      rows.push({ type: 'recentHeader', key: 'recent-header' });
      const shownRecent = showAllRecent ? recentItems : recentItems.slice(0, RECENT_SHOWN);
      for (const item of shownRecent) {
        rows.push({ type: 'recent', key: item.key, host: item.host, chat: item.chat, projectName: item.projectName });
      }
      if (shownRecent.length < recentItems.length) {
        rows.push({ type: 'moreRecent', key: 'more-recent', remaining: recentItems.length - shownRecent.length });
      }
      if (resumeNote) {
        rows.push({ type: 'resumeNote', key: 'resume-note', note: resumeNote });
      }
    }

    for (const host of uncachedHosts) {
      rows.push({ type: 'uncached', key: `uncached:${host.core}`, host });
    }

    if (!hasTeams && !awayPlaced.length && !recentItems.length && !uncachedHosts.length) {
      rows.push({ type: 'empty', key: 'empty-agents' });
    }

    return rows;
  }, [unpaired, hasTeams, teams, folded, awayPlaced, snoozedFolded, recentItems, showAllRecent, resumeNote, uncachedHosts]);

  const handleTouchStart = useCallback(() => {
    touchingRef.current = true;
  }, []);
  const handleTouchRelease = useCallback(() => {
    touchingRef.current = false;
    setTouchOrder((current) => (current ? undefined : current));
  }, []);

  const renderAgentItem = useCallback(
    ({ item }: { item: AgentListItem }) => {
      switch (item.type) {
        case 'unpaired':
          return (
            <View style={styles.unpairedItem}>
              <AccountHostCard host={item.host} />
            </View>
          );
        case 'awayNote':
          return <AwayNote />;
        case 'chief':
          return (
            <HostRowScope snapshot={item.host.snapshot}>
              <View style={[styles.rowGap, item.first && styles.topGap, item.host.stale && styles.staleRow]}>
                <TreeLines open={item.open}>
                  <ChiefRow
                    core={item.host.core}
                    project={item.project}
                    shown={item.chief}
                    mixed
                    now={now}
                    foldId={item.foldId}
                    foldCount={item.foldCount}
                    foldOpen={item.foldOpen}
                    teamNeedsYou={item.teamNeedsYou}
                    hostTag={showHostTags ? item.host.name : undefined}
                  />
                </TreeLines>
              </View>
            </HostRowScope>
          );
        case 'tree': {
          const { placed, folds, teamHostCore } = item;
          const entry = placed.item;
          const fold = folds && placed.below > 0 ? { count: placed.below, open: !folded.has(entry.id) } : undefined;
          const teamNeedsYou = fold != null && !fold.open && needingAbove.has(entry.id);
          const lead = placed.leadApart ? names.get(placed.leadApart) : undefined;
          const rowHostTag = showHostTags && (!teamHostCore || entry.host.core !== teamHostCore) ? entry.host.name : undefined;
          const onHold = entry.host.full ? holdFor(entry.host.core) : undefined;

          return (
            <HostRowScope snapshot={entry.host.snapshot}>
              <View style={[styles.rowGap, item.first && styles.topGap, entry.host.stale && styles.staleRow]}>
                <TreeLines depth={placed.depth} lines={placed.lines} open={placed.open}>
                  {entry.worker ? (
                    <WorkerRow worker={entry.worker} lead={lead} foldCount={fold?.count} foldOpen={fold?.open} />
                  ) : !entry.agent ? null : entry.agent.session == null ? (
                    <ChatRow
                      core={entry.host.core}
                      shown={entry.agent}
                      minute={minute}
                      onHold={onHold}
                      lead={lead}
                      hostTag={rowHostTag}
                      foldCount={fold?.count}
                      foldOpen={fold?.open}
                      teamNeedsYou={teamNeedsYou}
                    />
                  ) : (
                    <TerminalAgentRow
                      shown={entry.agent}
                      minute={minute}
                      onOpen={onOpenTerminals}
                      onHold={onHold}
                      lead={lead}
                      hostTag={rowHostTag}
                      foldCount={fold?.count}
                      foldOpen={fold?.open}
                      teamNeedsYou={teamNeedsYou}
                    />
                  )}
                </TreeLines>
              </View>
            </HostRowScope>
          );
        }
        case 'snoozedHeader':
          return (
            <Pressable
              onPress={() => toggleFolded('snoozed')}
              accessibilityRole="button"
              accessibilityState={{ expanded: !item.folded }}
              accessibilityLabel={`${t('Snoozed')}, ${item.count}`}>
              <SectionLabel
                count={item.count}
                action={
                  <View style={{ transform: [{ rotate: item.folded ? '0deg' : '90deg' }] }}>
                    <Icon name="IconChevron" size={12} color={colors.tertiary} />
                  </View>
                }>
                {t('Snoozed')}
              </SectionLabel>
            </Pressable>
          );
        case 'recentHeader':
          return <SectionLabel>{t('Recent')}</SectionLabel>;
        case 'recent': {
          const resumeKey = `${item.host.core}:${item.chat.id}`;
          return (
            <View style={[styles.rowGap, item.host.stale && styles.staleRow]}>
              <Row
                mark={<AgentIcon provider={item.chat.provider} size={20} />}
                title={item.chat.title}
                place={item.projectName}
                end={
                  <>
                    {showHostTags ? <HostTag name={item.host.name} /> : null}
                    {resuming === resumeKey ? <Working /> : <Text style={styles.age}>{formatAge(Number(item.chat.activeAt), now, t)}</Text>}
                  </>
                }
                onPress={() => void resumeRecent(item.host, item.chat)}
              />
            </View>
          );
        }
        case 'moreRecent':
          return (
            <Pressable
              onPress={() => setShowAllRecent(true)}
              style={({ pressed }) => [styles.more, pressed && styles.morePressed]}
              accessibilityRole="button">
              <Text style={styles.moreText}>{t('Show {count} more', { count: item.remaining })}</Text>
            </Pressable>
          );
        case 'resumeNote':
          return (
            <Text style={[styles.note, item.note.failed && styles.noteFailed]} accessibilityLiveRegion="polite">
              {item.note.text}
            </Text>
          );
        case 'uncached':
          return (
            <Pressable
              onPress={() => {
                haptics.tap();
                if (!item.host.connecting) retry(item.host.core);
              }}
              accessibilityRole="button"
              style={styles.reaching}>
              {item.host.connecting ? <Working /> : <Dot color={colors.rest} size={7} hollow />}
              <Text style={styles.reachingText} numberOfLines={1}>
                {item.host.connecting ? t('Reaching {host}…', { host: item.host.name }) : `${item.host.name} · ${item.host.statusLine}`}
              </Text>
            </Pressable>
          );
        case 'empty':
          return <EmptyState icon="IconAgent" text={t('No agents running.')} />;
      }
    },
    [styles, colors, now, showHostTags, folded, needingAbove, names, minute, onOpenTerminals, holdFor, t, resuming, resumeRecent],
  );

  const keyExtractor = useCallback((item: AgentListItem) => item.key, []);
  const getItemType = useCallback((item: AgentListItem) => item.type, []);
  const refreshControl = useMemo(
    () => (
      <RefreshControl
        refreshing={refreshing}
        onRefresh={onRefresh}
        tintColor={colors.accent}
        colors={[colors.accent]}
        progressBackgroundColor={colors.raised}
      />
    ),
    [refreshing, onRefresh, colors.accent, colors.raised],
  );

  return (
    <View style={styles.wrap} onTouchStart={handleTouchStart} onTouchEnd={handleTouchRelease} onTouchCancel={handleTouchRelease}>
      <FlashList
        data={agentRows}
        renderItem={renderAgentItem}
        keyExtractor={keyExtractor}
        getItemType={getItemType}
        showsVerticalScrollIndicator={false}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        refreshControl={refreshControl}
        contentContainerStyle={contentContainerStyle as never}
      />
      {snoozingHost ? <AwaySheet core={snoozingHost.core} shown={snoozingShown} onClose={() => setSnoozing(undefined)} /> : null}
    </View>
  );
});

const UnifiedTerminalsPane = memo(function UnifiedTerminalsPane({
  hosts,
  showHostTags,
  refreshing,
  onRefresh,
  contentContainerStyle,
}: {
  hosts: HostData[];
  showHostTags: boolean;
  refreshing: boolean;
  onRefresh: () => void;
  contentContainerStyle: ReturnType<typeof StyleSheet.flatten> | readonly unknown[];
}) {
  const colors = useColors();
  const refreshControl = useMemo(
    () => (
      <RefreshControl
        refreshing={refreshing}
        onRefresh={onRefresh}
        tintColor={colors.accent}
        colors={[colors.accent]}
        progressBackgroundColor={colors.raised}
      />
    ),
    [refreshing, onRefresh, colors.accent, colors.raised],
  );
  return (
    <ScrollView
      showsVerticalScrollIndicator={false}
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="on-drag"
      refreshControl={refreshControl}
      contentContainerStyle={contentContainerStyle as never}>
      <UnifiedTerminals hosts={hosts} showHostTags={showHostTags} />
    </ScrollView>
  );
});

const UnifiedCallsPane = memo(function UnifiedCallsPane({
  hosts,
  showHostTags,
  refreshing,
  onRefresh,
  contentContainerStyle,
}: {
  hosts: HostData[];
  showHostTags: boolean;
  refreshing: boolean;
  onRefresh: () => void;
  contentContainerStyle: ReturnType<typeof StyleSheet.flatten> | readonly unknown[];
}) {
  const colors = useColors();
  const minute = useMinute();
  const refreshControl = useMemo(
    () => (
      <RefreshControl
        refreshing={refreshing}
        onRefresh={onRefresh}
        tintColor={colors.accent}
        colors={[colors.accent]}
        progressBackgroundColor={colors.raised}
      />
    ),
    [refreshing, onRefresh, colors.accent, colors.raised],
  );
  return (
    <ScrollView
      showsVerticalScrollIndicator={false}
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="on-drag"
      refreshControl={refreshControl}
      contentContainerStyle={contentContainerStyle as never}>
      <UnifiedCalls hosts={hosts} now={minute * 60_000} showHostTags={showHostTags} />
    </ScrollView>
  );
});

const UnifiedTerminals = memo(function UnifiedTerminals({ hosts, showHostTags }: { hosts: HostData[]; showHostTags: boolean }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();

  const groups = useMemo(() => {
    const map = new Map<string, { host: HostData; session: SessionInfo }[]>();
    for (const host of hosts) {
      if (!host.snapshot) continue;
      for (const session of host.snapshot.sessions) {
        const project = host.snapshot.workspace.projects.find((known) => known.id === session.project)?.name ?? t('Other');
        const list = map.get(project) ?? [];
        list.push({ host, session });
        map.set(project, list);
      }
    }
    return [...map.entries()];
  }, [hosts, t]);

  if (!groups.length) return <EmptyState icon="IconTerminal" text={t('No terminals open.')} />;

  const titleOf = (session: SessionInfo) => {
    if (session.task) return session.task.label;
    if (session.agentName) return session.title ?? agentLabel(session.agentType ?? 'agent');
    return session.agentType ?? t('Terminal');
  };
  const detailOf = (session: SessionInfo) => {
    if (session.task) return session.task.command;
    if (session.running) return t('Running');
    if (session.exit?.signal) return t('stopped by {signal}', { signal: session.exit.signal });
    return session.exit?.code != null ? t('exited {code}', { code: session.exit.code }) : t('exited');
  };

  return (
    <>
      {groups.map(([project, items]) => {
        const uniqueHostCores = new Set(items.map((item) => item.host.core));
        const singleHost = uniqueHostCores.size === 1 ? items[0].host : undefined;
        return (
          <View key={project}>
            <SectionLabel action={showHostTags && singleHost ? <HostTag name={singleHost.name} /> : undefined}>{project}</SectionLabel>
            <Rows>
              {items.map(({ host, session }) => (
                <View key={`${host.core}:${session.id}`} style={host.stale ? styles.staleRow : undefined}>
                  <Row
                    dim={!session.running}
                    mark={<Icon name="IconTerminal" size={15} color={session.running ? colors.live : colors.tertiary} />}
                    name={session.task ? undefined : session.agentName}
                    title={titleOf(session)}
                    detail={<Text style={type.mono}>{detailOf(session)}</Text>}
                    end={
                      <>
                        {showHostTags && !singleHost ? <HostTag name={host.name} /> : null}
                        {session.running ? session.task ? <Working /> : <View style={styles.liveDot} /> : null}
                      </>
                    }
                  />
                </View>
              ))}
            </Rows>
          </View>
        );
      })}
    </>
  );
});

const UnifiedCalls = memo(function UnifiedCalls({ hosts, now, showHostTags }: { hosts: HostData[]; now: number; showHostTags: boolean }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();

  const open = useMemo(() => {
    const openAll: { host: HostData; call: PersonCall }[] = [];
    for (const host of hosts) {
      if (!host.snapshot) continue;
      for (const call of openCalls(host.snapshot)) openAll.push({ host, call });
    }
    openAll.sort((a, b) => b.call.raisedAt - a.call.raisedAt);
    return openAll;
  }, [hosts]);

  if (!open.length) {
    return <EmptyState icon="IconMessage" text={t(NO_CALLS)} />;
  }

  const projectName = (host: HostData, call: PersonCall) =>
    host.snapshot?.workspace.projects.find((project) => project.path === call.project)?.name ??
    call.project.split('/').pop() ??
    call.project;

  return (
    <Rows style={styles.topGap}>
      {open.map(({ host, call }) => (
        <HostRowScope key={`${host.core}:${call.id}`} snapshot={host.snapshot}>
          <View style={host.stale ? styles.staleRow : undefined}>
            <Row
              mark={<AskerMark agentId={call.asker.agentId} provider={call.asker.cli} chief={call.asker.chief} asking />}
              title={headline(call)}
              place={projectName(host, call)}
              end={
                <>
                  {showHostTags ? <HostTag name={host.name} /> : null}
                  <Text style={[styles.age, { color: colors.warn }]}>{formatAge(call.raisedAt, now, t)}</Text>
                </>
              }
              onPress={() => router.push(`/device/${host.core}/call/${call.id}`)}
            />
          </View>
        </HostRowScope>
      ))}
    </Rows>
  );
});

type HostPage = { host: HostData; page: ListedPage };
type ArtifactListItem =
  | { type: 'section'; key: string; label: string; count: number }
  | { type: 'page'; key: string; host: HostData; page: ListedPage }
  | { type: 'loading'; key: string }
  | { type: 'empty'; key: string; filtered: boolean };

const UnifiedArtifactRow = memo(function UnifiedArtifactRow({
  host,
  page,
  now,
  showHostTags,
}: {
  host: HostData;
  page: ListedPage;
  now: number;
  showHostTags: boolean;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const place = host.snapshot ? projectNameOf(host.snapshot, page.project) : undefined;
  const left = expiryShort(page, now, t);
  const kept = page.life === 'kept' || !!page.shared;
  const open = useCallback(() => {
    haptics.tap();
    router.push({
      pathname: '/device/[core]/page/[id]',
      params: { core: host.core, id: page.id, title: page.title },
    });
  }, [host.core, page.id, page.title]);

  return (
    <View style={styles.rowGap}>
      <Row
        mark={<Icon name="IconPresentation" size={16} color={page.shared ? colors.accent : colors.tertiary} />}
        title={page.title}
        place={place}
        detail={formatAge(page.shownAt, now, t)}
        end={
          <View style={styles.artifactEnd}>
            {showHostTags ? <HostTag name={host.name} /> : null}
            {kept ? <Icon name="IconPin" size={13} color={colors.accent} filled /> : left ? <Text style={styles.age}>{left}</Text> : null}
          </View>
        }
        onPress={open}
      />
    </View>
  );
});

const UnifiedArtifactsPane = memo(function UnifiedArtifactsPane({
  hosts,
  refreshSignal,
  showHostTags,
  active,
  refreshing,
  onRefresh,
  contentContainerStyle,
}: {
  hosts: HostData[];
  refreshSignal: number;
  showHostTags: boolean;
  active: boolean;
  refreshing: boolean;
  onRefresh: () => void;
  contentContainerStyle: ReturnType<typeof StyleSheet.flatten> | readonly unknown[];
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const focused = useIsFocused();
  const minute = useMinute();
  const now = minute * 60_000;
  const [query, setQuery] = useState('');
  const [debounced, setDebounced] = useState('');
  const [searchFocused, setSearchFocused] = useState(false);
  const trimmed = query.trim();
  const words = trimmed ? debounced : '';

  useEffect(() => {
    if (!trimmed) return;
    const timer = setTimeout(() => setDebounced(trimmed), 150);
    return () => clearTimeout(timer);
  }, [trimmed]);

  const targets = useMemo(() => hosts.map((host) => ({ core: host.core, connection: connectionOf(host.live) })), [hosts]);
  const { byCore, loading } = useMultiHostPagesList(targets, {
    words,
    enabled: focused && active,
    refreshSignal,
  });

  const listItems = useMemo<ArtifactListItem[]>(() => {
    let loaded = false;
    const merged: HostPage[] = [];
    for (const host of hosts) {
      const list = byCore[host.core];
      if (list !== undefined) {
        loaded = true;
        for (const page of list) merged.push({ host, page });
      }
    }
    if (!loaded && loading) return [{ type: 'loading', key: 'loading' }];
    merged.sort((a, b) => b.page.shownAt - a.page.shownAt);
    const shared: HostPage[] = [];
    const expiring: HostPage[] = [];
    const kept: HostPage[] = [];
    for (const entry of merged) {
      if (entry.page.shared) shared.push(entry);
      else if (entry.page.life === 'kept') kept.push(entry);
      else expiring.push(entry);
    }
    const rows: ArtifactListItem[] = [];
    const pushSection = (key: string, label: string, items: HostPage[]) => {
      if (!items.length) return;
      rows.push({ type: 'section', key: `sec:${key}`, label, count: items.length });
      for (const entry of items) {
        rows.push({ type: 'page', key: `${entry.host.core}:${entry.page.id}`, host: entry.host, page: entry.page });
      }
    };
    pushSection('shared', t('Shared'), shared);
    pushSection('expiring', t('Expiring'), expiring);
    pushSection('kept', t('Kept'), kept);
    if (!rows.length) rows.push({ type: 'empty', key: 'empty', filtered: Boolean(words) });
    return rows;
  }, [hosts, byCore, loading, t, words]);

  const renderArtifactItem = useCallback(
    ({ item }: { item: ArtifactListItem }) => {
      switch (item.type) {
        case 'section':
          return <SectionLabel count={item.count}>{item.label}</SectionLabel>;
        case 'page':
          return <UnifiedArtifactRow host={item.host} page={item.page} now={now} showHostTags={showHostTags} />;
        case 'loading':
          return (
            <View style={styles.loading}>
              <Working />
              <Text style={type.meta}>{t('Loading artifacts…')}</Text>
            </View>
          );
        case 'empty':
          return (
            <EmptyState
              icon={item.filtered ? 'IconSearch' : 'IconPresentation'}
              text={item.filtered ? t('No artifacts match.') : t('No artifacts yet.')}
            />
          );
      }
    },
    [now, showHostTags, styles.loading, type.meta, t],
  );

  const keyExtractor = useCallback((item: ArtifactListItem) => item.key, []);
  const getItemType = useCallback((item: ArtifactListItem) => item.type, []);
  const refreshControl = useMemo(
    () => (
      <RefreshControl
        refreshing={refreshing}
        onRefresh={onRefresh}
        tintColor={colors.accent}
        colors={[colors.accent]}
        progressBackgroundColor={colors.raised}
      />
    ),
    [refreshing, onRefresh, colors.accent, colors.raised],
  );

  const searchHeader = useMemo(
    () => (
      <View style={styles.topGap}>
        <View style={[styles.search, searchFocused && styles.searchFocused]}>
          <Icon name="IconSearch" size={15} color={colors.tertiary} />
          <TextInput
            value={query}
            onChangeText={setQuery}
            placeholder={t('Find an artifact…')}
            placeholderTextColor={colors.tertiary}
            style={styles.searchInput}
            autoCorrect={false}
            autoCapitalize="none"
            keyboardAppearance={keyboardFor(colors)}
            returnKeyType="search"
            onFocus={() => setSearchFocused(true)}
            onBlur={() => setSearchFocused(false)}
            accessibilityLabel={t('Search artifacts')}
          />
          {query ? (
            <Pressable
              onPress={() => setQuery('')}
              hitSlop={8}
              accessibilityRole="button"
              accessibilityLabel={t('Clear search')}
              style={styles.clear}>
              <Icon name="IconClose" size={13} color={colors.tertiary} />
            </Pressable>
          ) : null}
        </View>
      </View>
    ),
    [colors, query, searchFocused, styles.clear, styles.search, styles.searchFocused, styles.searchInput, styles.topGap, t],
  );

  return (
    <FlashList
      data={listItems}
      renderItem={renderArtifactItem}
      keyExtractor={keyExtractor}
      getItemType={getItemType}
      ListHeaderComponent={searchHeader}
      showsVerticalScrollIndicator={false}
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="on-drag"
      refreshControl={refreshControl}
      contentContainerStyle={contentContainerStyle as never}
    />
  );
});

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    wrap: { flex: 1 },
    tabsBar: { paddingHorizontal: 16, paddingBottom: 6 },
    panes: { flex: 1, position: 'relative' },
    scroll: { paddingHorizontal: 16 },
    unpairedItem: { paddingTop: 6, marginBottom: 4 },
    rowGap: { marginBottom: 2 },
    topGap: { marginTop: 10 },
    staleRow: { opacity: 0.55 },
    age: { fontFamily: fonts.ui, fontSize: 12, color: colors.tertiary, fontVariant: ['tabular-nums'] },
    more: { minHeight: 40, justifyContent: 'center', paddingLeft: 38, paddingRight: 8, borderRadius: 9 },
    morePressed: { backgroundColor: colors.active },
    moreText: { ...type.meta, fontSize: 13 },
    note: { ...type.meta, fontSize: 12.5, paddingHorizontal: 8, paddingTop: 8 },
    noteFailed: { color: colors.danger },
    reaching: { flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 8, paddingVertical: 12 },
    reachingText: { ...type.meta, flex: 1 },
    liveDot: { width: 7, height: 7, borderRadius: 4, backgroundColor: colors.live },
    search: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 8,
      height: 38,
      paddingHorizontal: 11,
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.sunken,
    },
    searchFocused: { borderColor: colors.borderSelected },
    searchInput: { flex: 1, fontFamily: fonts.ui, fontSize: 14.5, color: colors.ink, paddingVertical: 0 },
    clear: { width: 22, height: 22, alignItems: 'center', justifyContent: 'center' },
    loading: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, paddingTop: 48, paddingBottom: 24 },
    artifactEnd: { flexDirection: 'row', alignItems: 'center', gap: 6 },
  });
};
