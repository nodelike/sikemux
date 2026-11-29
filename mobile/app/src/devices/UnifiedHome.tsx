import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { LayoutAnimation, Pressable, RefreshControl, ScrollView, StyleSheet, Text, TextInput, View } from 'react-native';
import { router, useIsFocused } from 'expo-router';
import type { Device } from '@sikemux/protocol';

import { agentLabel } from '@shared/agents/catalog';
import { headline, NO_CALLS } from '@shared/calls/words';
import { formatAge } from '@shared/lib/format';
import type { PersonCall, RecentInfo, SessionInfo } from '@shared/wire.generated';
import { retryHosts } from '@/account/session';
import { AskerMark } from '@/calls/AskerMark';
import { ChiefRow } from '@/calls/ChiefRow';
import { openCalls } from '@/calls/hostCalls';
import { problem as problemOf } from '@/core/problem';
import type { Snapshot } from '@/core/protocol';
import { Dot, Working } from '@/devices/AgentMarks';
import { TreeLines, teamFold } from '@/devices/AgentTree';
import { AwayNote, AwaySheet } from '@/devices/AwaySheet';
import { FacesContext } from '@/devices/Buddy';
import { CrewContext, useCrewOf } from '@/devices/Crew';
import { AwayGroup, ChatRow, TerminalAgentRow, type Tab } from '@/devices/DeviceAgents';
import { useFoldedKeys } from '@/devices/folded';
import { HostTabs } from '@/devices/HostContent';
import { AccountHostCard, HostTag } from '@/devices/HostOnboarding';
import { connectionOf, isQuietReconnect, reloadDevices, retry, useAllLive, type Live } from '@/devices/hub';
import { deviceName, type PairedDevice } from '@/devices/paired';
import { WorkerRow } from '@/devices/RemoteWorker';
import { hostStatus } from '@/devices/status';
import { tree, type Placed } from '@/devices/tree';
import { buildUnifiedTeams, byStarter, keptStillTeams, type UnifiedHostRef, type UnifiedItem } from '@/devices/unifiedTree';
import { useT } from '@/i18n';
import { listPages, rememberPages, type ListedPage } from '@/pages/api';
import { expiryShort, projectNameOf } from '@/pages/life';
import { haptics } from '@/ui/haptics';
import { AgentIcon, Icon } from '@/ui/Icon';
import { Row, Rows, SectionLabel } from '@/ui/list';
import { useAnimating, useMinute } from '@/ui/motion';
import { EmptyState } from '@/ui/prompt';
import { useBottomGap } from '@/ui/screen';
import { fonts, keyboardFor, type Palette, typeFor, useColors, useStyles, useType } from '@/ui/theme';

type HostData = UnifiedHostRef & {
  device: PairedDevice;
  live: Live;
  online: boolean;
  connecting: boolean;
  statusLine: string;
};

const RECENT_SHOWN = 10;
const leafOf = (item: UnifiedItem<HostData>) => item;

function HostRowScope({ snapshot, children }: { snapshot?: Snapshot; children: ReactNode }) {
  const agents = snapshot?.workspace.agents;
  const style = snapshot?.faceStyle;
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );
  const crew = useCrewOf(snapshot);
  return (
    <FacesContext.Provider value={faces}>
      <CrewContext value={crew}>{children}</CrewContext>
    </FacesContext.Provider>
  );
}

/**
 * Unified cross-device Home ("All" mode when 2+ hosts are paired): draws the desktop tab rail's All Projects tree
 * across every paired host (folded projects ranked by standing, @Chief headers with host badges, collapsible
 * parent-child agent trees, snoozed, and recent), plus Terminals, open Asks, and Artifacts.
 */
export function UnifiedHome({
  devices,
  accountHosts,
  unpaired,
  watching,
}: {
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  unpaired: readonly Device[];
  watching: boolean;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const bottom = useBottomGap();
  const minute = useMinute();
  const now = minute * 60_000;
  const animating = useAnimating();
  const cores = useMemo(() => devices.map((device) => device.core), [devices]);
  const lives = useAllLive(cores, watching);
  const foldedKeys = useFoldedKeys();
  const folded = useMemo(
    () => new Set(foldedKeys.flatMap((key) => (key.startsWith(teamFold('')) ? [key.slice(teamFold('').length)] : []))),
    [foldedKeys],
  );

  const [tab, setTab] = useState<Tab>('agents');
  const [refreshing, setRefreshing] = useState(false);
  const [showAllRecent, setShowAllRecent] = useState(false);
  const [resuming, setResuming] = useState<string>();
  const [resumeNote, setResumeNote] = useState<{ text: string; failed: boolean }>();
  const [snoozing, setSnoozing] = useState<{ core: string; agentId: string }>();
  const [pagesRefresh, setPagesRefresh] = useState(0);
  const [touchOrder, setTouchOrder] = useState<string[]>();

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

  const switchTo = (next: Tab) => {
    if (next !== tab) haptics.select();
    setTab(next);
  };

  const refresh = () => {
    setRefreshing(true);
    devices.forEach((device) => retry(device.core));
    retryHosts();
    if (tab === 'pages') setPagesRefresh((n) => n + 1);
    void reloadDevices().finally(() => setRefreshing(false));
  };

  const resumeRecent = async (host: HostData, chat: RecentInfo) => {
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
  };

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

  const teams = keptStillTeams(rawTeams, touchOrder);
  const order = teams.map((team) => team.id).join('|');
  const [shownOrder, setShownOrder] = useState(order);
  if (shownOrder !== order) {
    setShownOrder(order);
    if (animating) LayoutAnimation.configureNext(LayoutAnimation.create(280, 'easeInEaseOut', 'opacity'));
  }

  const snoozingHost = snoozing ? hosts.find((host) => host.core === snoozing.core) : undefined;
  const snoozingShown =
    snoozing && snoozingHost?.snapshot ? snoozingHost.snapshot.inbox.agents.find((agent) => agent.agentId === snoozing.agentId) : undefined;

  const shownRecent = showAllRecent ? recentItems : recentItems.slice(0, RECENT_SHOWN);
  const awayPlaced = tree(snoozed, leafOf, 0, new Set());

  const renderTreeRow = (placed: Placed<UnifiedItem<HostData>>, folds: boolean, teamHostCore?: string) => {
    const { item } = placed;
    const fold = folds && placed.below > 0 ? { count: placed.below, open: !folded.has(item.id) } : undefined;
    const teamNeedsYou = fold != null && !fold.open && needingAbove.has(item.id);
    const lead = placed.leadApart ? names.get(placed.leadApart) : undefined;
    const rowHostTag = showHostTags && (!teamHostCore || item.host.core !== teamHostCore) ? item.host.name : undefined;
    const onHold = item.host.full ? () => setSnoozing({ core: item.host.core, agentId: item.id }) : undefined;

    return (
      <HostRowScope key={`${item.host.core}:${item.id}`} snapshot={item.host.snapshot}>
        <View style={item.host.stale ? styles.staleRow : undefined}>
          <TreeLines depth={placed.depth} lines={placed.lines} open={placed.open}>
            {item.worker ? (
              <WorkerRow worker={item.worker} lead={lead} foldCount={fold?.count} foldOpen={fold?.open} />
            ) : !item.agent ? null : item.agent.session == null ? (
              <ChatRow
                core={item.host.core}
                shown={item.agent}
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
                shown={item.agent}
                minute={minute}
                onOpen={() => switchTo('terminals')}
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
  };

  const hasTeams = teams.some((team) => team.project || team.items.length > 0);

  return (
    <View style={styles.wrap}>
      <View style={styles.tabsBar}>
        <HostTabs tab={tab} calling={totalOpenCalls} onSwitch={switchTo} />
      </View>
      <ScrollView
        showsVerticalScrollIndicator={false}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        refreshControl={
          <RefreshControl
            refreshing={refreshing}
            onRefresh={refresh}
            tintColor={colors.accent}
            colors={[colors.accent]}
            progressBackgroundColor={colors.raised}
          />
        }
        contentContainerStyle={[styles.scroll, { paddingBottom: bottom + 24 }]}>
        {tab === 'agents' ? (
          <>
            {unpaired.length ? (
              <View style={styles.unpaired}>
                {unpaired.map((host) => (
                  <AccountHostCard key={host.key} host={host} />
                ))}
              </View>
            ) : null}
            <AwayNote />
            {hasTeams ? (
              <View
                onTouchStart={() => setTouchOrder((current) => current ?? teams.map((team) => team.id))}
                onTouchEnd={() => setTouchOrder(undefined)}
                onTouchCancel={() => setTouchOrder(undefined)}>
                <Rows style={styles.topGap}>
                  {teams.map((team) => {
                    const { led, own } = team.project ? byStarter(team.items) : { led: [], own: team.items };
                    const chiefFoldId = team.project ? `chief:${team.project.id}` : undefined;
                    const chiefShut = chiefFoldId != null && led.length > 0 && folded.has(chiefFoldId);
                    const ledNeedsYou = led.some((item) => item.agent?.group === 'blocked');
                    const placed = chiefShut ? [] : tree(led, leafOf, 1, folded);
                    return (
                      <Fragment key={team.id}>
                        {team.project && team.host && chiefFoldId ? (
                          <HostRowScope snapshot={team.host.snapshot}>
                            <View style={team.host.stale ? styles.staleRow : undefined}>
                              <TreeLines open={placed.length > 0}>
                                <ChiefRow
                                  core={team.host.core}
                                  project={team.project}
                                  shown={team.chief}
                                  mixed
                                  now={now}
                                  foldId={led.length > 0 ? chiefFoldId : undefined}
                                  foldCount={led.length > 0 ? led.length : undefined}
                                  foldOpen={!chiefShut}
                                  teamNeedsYou={chiefShut && ledNeedsYou}
                                  hostTag={showHostTags ? team.host.name : undefined}
                                />
                              </TreeLines>
                            </View>
                          </HostRowScope>
                        ) : null}
                        {placed.map((entry) => renderTreeRow(entry, true, team.host?.core))}
                        {tree(own, leafOf, 0, folded).map((entry) => renderTreeRow(entry, true, team.host?.core))}
                      </Fragment>
                    );
                  })}
                </Rows>
              </View>
            ) : null}

            <AwayGroup label={t('Snoozed')} fold="snoozed" count={awayPlaced.length}>
              {awayPlaced.map((entry) => renderTreeRow(entry, false))}
            </AwayGroup>

            {recentItems.length ? (
              <>
                <SectionLabel>{t('Recent')}</SectionLabel>
                <Rows>
                  {shownRecent.map(({ key, host, chat, projectName }) => {
                    const resumeKey = `${host.core}:${chat.id}`;
                    return (
                      <View key={key} style={host.stale ? styles.staleRow : undefined}>
                        <Row
                          mark={<AgentIcon provider={chat.provider} size={20} />}
                          title={chat.title}
                          place={projectName}
                          end={
                            <>
                              {showHostTags ? <HostTag name={host.name} /> : null}
                              {resuming === resumeKey ? (
                                <Working />
                              ) : (
                                <Text style={styles.age}>{formatAge(Number(chat.activeAt), now, t)}</Text>
                              )}
                            </>
                          }
                          onPress={() => void resumeRecent(host, chat)}
                        />
                      </View>
                    );
                  })}
                  {shownRecent.length < recentItems.length ? (
                    <Pressable
                      onPress={() => setShowAllRecent(true)}
                      style={({ pressed }) => [styles.more, pressed && styles.morePressed]}
                      accessibilityRole="button">
                      <Text style={styles.moreText}>{t('Show {count} more', { count: recentItems.length - shownRecent.length })}</Text>
                    </Pressable>
                  ) : null}
                </Rows>
                {resumeNote ? (
                  <Text style={[styles.note, resumeNote.failed && styles.noteFailed]} accessibilityLiveRegion="polite">
                    {resumeNote.text}
                  </Text>
                ) : null}
              </>
            ) : null}

            {uncachedHosts.map((host) => (
              <Pressable
                key={host.core}
                onPress={() => {
                  haptics.tap();
                  if (!host.connecting) retry(host.core);
                }}
                accessibilityRole="button"
                style={styles.reaching}>
                {host.connecting ? <Working /> : <Dot color={colors.rest} size={7} hollow />}
                <Text style={styles.reachingText} numberOfLines={1}>
                  {host.connecting ? t('Reaching {host}…', { host: host.name }) : `${host.name} · ${host.statusLine}`}
                </Text>
              </Pressable>
            ))}

            {!hasTeams && !awayPlaced.length && !recentItems.length && !uncachedHosts.length ? (
              <EmptyState icon="IconAgent" text={t('No agents running.')} />
            ) : null}
          </>
        ) : tab === 'terminals' ? (
          <UnifiedTerminals hosts={hosts} showHostTags={showHostTags} />
        ) : tab === 'calls' ? (
          <UnifiedCalls hosts={hosts} now={now} showHostTags={showHostTags} />
        ) : (
          <UnifiedArtifacts hosts={hosts} now={now} refreshSignal={pagesRefresh} showHostTags={showHostTags} />
        )}
      </ScrollView>
      {snoozingHost ? <AwaySheet core={snoozingHost.core} shown={snoozingShown} onClose={() => setSnoozing(undefined)} /> : null}
    </View>
  );
}

function UnifiedTerminals({ hosts, showHostTags }: { hosts: HostData[]; showHostTags: boolean }) {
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
}

function UnifiedCalls({ hosts, now, showHostTags }: { hosts: HostData[]; now: number; showHostTags: boolean }) {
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
}

type HostPage = { host: HostData; page: ListedPage };

function UnifiedArtifacts({
  hosts,
  now,
  refreshSignal,
  showHostTags,
}: {
  hosts: HostData[];
  now: number;
  refreshSignal: number;
  showHostTags: boolean;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const focused = useIsFocused();
  const [query, setQuery] = useState('');
  const [debounced, setDebounced] = useState('');
  const [searchFocused, setSearchFocused] = useState(false);
  const [items, setItems] = useState<HostPage[]>();
  const requestId = useRef(0);
  const trimmed = query.trim();
  const words = trimmed ? debounced : '';

  useEffect(() => {
    if (!trimmed) return;
    const timer = setTimeout(() => setDebounced(trimmed), 150);
    return () => clearTimeout(timer);
  }, [trimmed]);

  const connectedKey = hosts
    .filter((host) => connectionOf(host.live))
    .map((host) => host.core)
    .join(',');

  const hostsRef = useRef(hosts);
  useEffect(() => {
    hostsRef.current = hosts;
  });

  useEffect(() => {
    if (!focused) return;
    const connected = hostsRef.current.filter((host) => connectionOf(host.live));
    const token = (requestId.current += 1);
    if (!connected.length) {
      Promise.resolve().then(() => {
        if (requestId.current === token) setItems([]);
      });
      return;
    }
    Promise.allSettled(
      connected.map(async (host) => {
        const connection = connectionOf(host.live);
        if (!connection) return [] as HostPage[];
        const listed = await listPages(connection, words ? { words } : {});
        rememberPages(host.core, listed);
        return listed.map((page) => ({ host, page }));
      }),
    ).then((results) => {
      if (requestId.current !== token) return;
      const merged = results
        .flatMap((result) => (result.status === 'fulfilled' ? result.value : []))
        .sort((a, b) => b.page.shownAt - a.page.shownAt);
      setItems(merged);
    });
  }, [focused, connectedKey, words, refreshSignal]);

  const sections = useMemo(() => {
    const all = items ?? [];
    const shared: HostPage[] = [];
    const expiring: HostPage[] = [];
    const kept: HostPage[] = [];
    for (const entry of all) {
      if (entry.page.shared) shared.push(entry);
      else if (entry.page.life === 'kept') kept.push(entry);
      else expiring.push(entry);
    }
    return [
      { key: 'shared', label: t('Shared'), items: shared },
      { key: 'expiring', label: t('Expiring'), items: expiring },
      { key: 'kept', label: t('Kept'), items: kept },
    ].filter((section) => section.items.length > 0);
  }, [items, t]);

  return (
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
      {items === undefined ? (
        <View style={styles.loading}>
          <Working />
          <Text style={type.meta}>{t('Loading artifacts…')}</Text>
        </View>
      ) : !sections.length ? (
        <EmptyState icon={words ? 'IconSearch' : 'IconPresentation'} text={words ? t('No artifacts match.') : t('No artifacts yet.')} />
      ) : (
        sections.map((section) => (
          <View key={section.key}>
            <SectionLabel count={section.items.length}>{section.label}</SectionLabel>
            <Rows>
              {section.items.map(({ host, page }) => {
                const place = host.snapshot ? projectNameOf(host.snapshot, page.project) : undefined;
                const left = expiryShort(page, now, t);
                const kept = page.life === 'kept' || !!page.shared;
                return (
                  <Row
                    key={`${host.core}:${page.id}`}
                    mark={<Icon name="IconPresentation" size={16} color={page.shared ? colors.accent : colors.tertiary} />}
                    title={page.title}
                    place={place}
                    detail={formatAge(page.shownAt, now, t)}
                    end={
                      <View style={styles.artifactEnd}>
                        {showHostTags ? <HostTag name={host.name} /> : null}
                        {kept ? (
                          <Icon name="IconPin" size={13} color={colors.accent} filled />
                        ) : left ? (
                          <Text style={styles.age}>{left}</Text>
                        ) : null}
                      </View>
                    }
                    onPress={() => {
                      haptics.tap();
                      router.push({
                        pathname: '/device/[core]/page/[id]',
                        params: { core: host.core, id: page.id, title: page.title },
                      });
                    }}
                  />
                );
              })}
            </Rows>
          </View>
        ))
      )}
    </View>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    wrap: { flex: 1 },
    tabsBar: { paddingHorizontal: 16, paddingBottom: 6 },
    scroll: { paddingHorizontal: 16 },
    unpaired: { gap: 10, paddingTop: 6 },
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
