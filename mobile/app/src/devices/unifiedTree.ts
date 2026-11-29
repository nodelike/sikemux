import type { AgentShown, ProjectInfo, RemoteAgent } from '@shared/wire.generated';
import type { Snapshot } from '@/core/protocol';
import { above, topOf } from '@/devices/tree';

export type UnifiedHostRef = {
  core: string;
  name: string;
  snapshot?: Snapshot;
  stale: boolean;
  full: boolean;
};

export type UnifiedItem<H extends UnifiedHostRef = UnifiedHostRef> = {
  id: string;
  host: H;
  lead?: string;
  project?: string;
  snoozed: boolean;
  away: boolean;
  chiefLed: boolean;
  startedAt?: number;
  agent?: AgentShown;
  worker?: RemoteAgent;
};

export type UnifiedTeam<H extends UnifiedHostRef = UnifiedHostRef> = {
  id: string;
  host?: H;
  project?: ProjectInfo;
  chief?: AgentShown;
  items: UnifiedItem<H>[];
};

const RANK: Record<string, number> = { needsYou: 0, atWork: 1 };
export const projectStandingRank = (project: ProjectInfo) => RANK[project.standing ?? 'atRest'] ?? 2;

/**
 * Merges per-host agent lists in the desktop tab rail's order (`app/src/agents/rows.rs::merged`): each lead keeps its
 * contiguous workers after it, and runs from different hosts interleave by earliest `startedAt`, breaking ties by host order.
 */
function mergeHostLists<H extends UnifiedHostRef>(lists: UnifiedItem<H>[][]): UnifiedItem<H>[] {
  if (lists.length <= 1) return lists[0] ?? [];
  const queues = lists.map((list) => {
    const groups: UnifiedItem<H>[][] = [];
    for (const item of list) {
      const last = groups[groups.length - 1];
      if (last && item.lead && last.some((mate) => mate.id === item.lead)) {
        last.push(item);
      } else {
        groups.push([item]);
      }
    }
    return groups;
  });
  const merged: UnifiedItem<H>[] = [];
  for (;;) {
    let bestIndex = -1;
    let bestStart = Number.POSITIVE_INFINITY;
    for (let i = 0; i < queues.length; i++) {
      const head = queues[i][0]?.[0];
      if (!head) continue;
      const start = head.startedAt ?? Number.POSITIVE_INFINITY;
      if (bestIndex === -1 || start < bestStart) {
        bestIndex = i;
        bestStart = start;
      }
    }
    if (bestIndex === -1) return merged;
    const next = queues[bestIndex].shift();
    if (next) merged.push(...next);
  }
}

export function byStarter<H extends UnifiedHostRef>(items: UnifiedItem<H>[]) {
  const byId = new Map(items.map((item) => [item.id, item]));
  const top = topOf(items);
  const isChiefLed = (item: UnifiedItem<H>) => byId.get(top.get(item.id) ?? '')?.chiefLed === true;
  return {
    led: items.filter(isChiefLed),
    own: items.filter((item) => !isChiefLed(item)),
  };
}

export function keptStillTeams<T extends { id: string }>(teams: T[], held: string[] | undefined): T[] {
  if (!held) return teams;
  const at = new Map(held.map((id, index) => [id, index]));
  return teams
    .map((team, index) => ({ team, rank: at.get(team.id) ?? held.length + index }))
    .sort((a, b) => a.rank - b.rank)
    .map(({ team }) => team);
}

/**
 * Builds the desktop tab rail's All-Projects tree across all paired hosts:
 * - Folds multi-host copies sharing `project.identity` into one project team led by the chief's host.
 * - Sorts project teams by most urgent standing (`needsYou` -> `atWork` -> `atRest`), then host/project order.
 * - Deduplicates linked-host `remoteAgents` against live paired hosts while preserving their `lead` link.
 * - Keeps settled/snoozed leads dimmed in place while any descendant is active, and separates idle snoozed agents.
 */
export function buildUnifiedTeams<H extends UnifiedHostRef>(
  hosts: readonly H[],
): {
  teams: UnifiedTeam<H>[];
  snoozed: UnifiedItem<H>[];
  names: Map<string, string>;
  needingAbove: Set<string>;
} {
  type Copy = { host: H; hostIndex: number; project: ProjectInfo; projectIndex: number };
  type FoldedGroup = {
    key: string;
    copies: Copy[];
    rank: number;
    firstHostIndex: number;
    firstProjectIndex: number;
  };

  const chiefs = new Set<string>();
  const names = new Map<string, string>();
  const openProjectsByHost = new Map<string, Set<string>>();

  for (const host of hosts) {
    const snapshot = host.snapshot;
    if (!snapshot) continue;
    const openProjects = new Set<string>();
    for (const agent of snapshot.inbox.agents) {
      if (agent.name) names.set(agent.agentId, agent.name);
      if (agent.chief) chiefs.add(agent.agentId);
      if (agent.project && agent.snoozedUntil == null && agent.settledAt == null) {
        openProjects.add(agent.project);
      }
    }
    for (const worker of snapshot.inbox.remoteAgents) {
      if (worker.name && !names.has(worker.agentId)) names.set(worker.agentId, worker.name);
    }
    openProjectsByHost.set(host.core, openProjects);
  }

  const foldedGroups: FoldedGroup[] = [];
  const byIdentity = new Map<string, FoldedGroup>();
  const copyToGroupKey = new Map<string, string>();

  hosts.forEach((host, hostIndex) => {
    const snapshot = host.snapshot;
    if (!snapshot) return;
    const openProjects = openProjectsByHost.get(host.core);
    snapshot.workspace.projects.forEach((project, projectIndex) => {
      const shown =
        project.chief != null || project.chiefHome != null || (project.agents ?? 0) > 0 || openProjects?.has(project.id) === true;
      if (!shown) return;

      const copy: Copy = { host, hostIndex, project, projectIndex };
      const rank = projectStandingRank(project);
      const existing = project.identity ? byIdentity.get(project.identity) : undefined;
      if (existing) {
        existing.copies.push(copy);
        if (rank < existing.rank) existing.rank = rank;
        copyToGroupKey.set(`${host.core}:${project.id}`, existing.key);
      } else {
        const key = project.identity ? `id:${project.identity}` : `${host.core}:${project.id}`;
        const group: FoldedGroup = {
          key,
          copies: [copy],
          rank,
          firstHostIndex: hostIndex,
          firstProjectIndex: projectIndex,
        };
        foldedGroups.push(group);
        if (project.identity) byIdentity.set(project.identity, group);
        copyToGroupKey.set(`${host.core}:${project.id}`, key);
      }
    });
  });

  foldedGroups.sort((a, b) => a.rank - b.rank || a.firstHostIndex - b.firstHostIndex || a.firstProjectIndex - b.firstProjectIndex);

  // Pick each folded group's primary copy: chief owner first (highest chiefCount), else chiefHome target, else first copy.
  const pickPrimary = (group: FoldedGroup): Copy => {
    const owners = group.copies.filter((copy) => copy.project.chief != null && copy.project.chiefHome == null);
    if (owners.length) {
      return owners.reduce((best, next) => ((next.project.chiefCount ?? 0) > (best.project.chiefCount ?? 0) ? next : best));
    }
    for (const copy of group.copies) {
      const homeHost = copy.project.chiefHome?.host;
      if (!homeHost) continue;
      const target = group.copies.find((candidate) => candidate.host.core === homeHost);
      if (target) return target;
    }
    return group.copies[0];
  };

  // Map remote worker leads so live agents on a paired linked host still hang under their cross-host spawner.
  const remoteLeadByAgent = new Map<string, { lead?: string; projectKey?: string }>();
  for (const host of hosts) {
    const snapshot = host.snapshot;
    if (!snapshot) continue;
    for (const worker of snapshot.inbox.remoteAgents) {
      if (!remoteLeadByAgent.has(worker.agentId)) {
        remoteLeadByAgent.set(worker.agentId, {
          lead: worker.lead ?? undefined,
          projectKey: worker.project ? copyToGroupKey.get(`${host.core}:${worker.project}`) : undefined,
        });
      }
    }
  }

  const hostIndexOf = new Map(hosts.map((host, index) => [host.core, index]));
  const allItems: UnifiedItem<H>[] = [];
  const seen = new Set<string>();

  for (const host of hosts) {
    const snapshot = host.snapshot;
    if (!snapshot) continue;
    for (const shown of snapshot.inbox.agents) {
      if (shown.chief || seen.has(shown.agentId)) continue;
      seen.add(shown.agentId);
      const rawLead = shown.lead ?? remoteLeadByAgent.get(shown.agentId)?.lead;
      const chiefLed = rawLead != null && chiefs.has(rawLead);
      const lead = rawLead && !chiefs.has(rawLead) ? rawLead : undefined;
      const groupKey =
        (shown.project ? copyToGroupKey.get(`${host.core}:${shown.project}`) : undefined) ??
        remoteLeadByAgent.get(shown.agentId)?.projectKey;
      allItems.push({
        id: shown.agentId,
        host,
        lead,
        project: groupKey,
        snoozed: shown.snoozedUntil != null,
        away: shown.snoozedUntil != null || shown.settledAt != null,
        chiefLed,
        startedAt: shown.startedAt ?? undefined,
        agent: shown,
      });
    }
  }

  for (const host of hosts) {
    const snapshot = host.snapshot;
    if (!snapshot) continue;
    for (const worker of snapshot.inbox.remoteAgents) {
      if (seen.has(worker.agentId)) continue;
      seen.add(worker.agentId);
      const rawLead = worker.lead ?? undefined;
      const chiefLed = rawLead != null && chiefs.has(rawLead);
      const lead = rawLead && !chiefs.has(rawLead) ? rawLead : undefined;
      const groupKey = worker.project ? copyToGroupKey.get(`${host.core}:${worker.project}`) : undefined;
      allItems.push({
        id: worker.agentId,
        host,
        lead,
        project: groupKey,
        snoozed: worker.snoozedUntil != null,
        away: worker.snoozedUntil != null || worker.settledAt != null,
        chiefLed,
        startedAt: worker.startedAt ?? undefined,
        worker,
      });
    }
  }

  const leading = above(
    allItems,
    allItems.filter((item) => !item.away).map((item) => item.id),
  );
  const main = allItems.filter((item) => !item.away || leading.has(item.id));
  const snoozed = allItems.filter((item) => item.snoozed && !leading.has(item.id));
  const needingAbove = above(
    main,
    main.filter((item) => item.agent?.group === 'blocked').map((item) => item.id),
  );

  const byId = new Map(main.map((item) => [item.id, item]));
  const top = topOf(main);
  const homeGroup = (item: UnifiedItem<H>) => byId.get(top.get(item.id) ?? '')?.project;

  const groupedByTeam = new Map<string, Map<number, UnifiedItem<H>[]>>();
  const looseByHost = new Map<number, UnifiedItem<H>[]>();
  const placedGroups = new Set(foldedGroups.map((group) => group.key));

  for (const item of main) {
    const groupKey = homeGroup(item);
    const hIndex = hostIndexOf.get(item.host.core) ?? 0;
    if (groupKey && placedGroups.has(groupKey)) {
      let perHost = groupedByTeam.get(groupKey);
      if (!perHost) {
        perHost = new Map();
        groupedByTeam.set(groupKey, perHost);
      }
      const list = perHost.get(hIndex) ?? [];
      list.push(item);
      perHost.set(hIndex, list);
    } else {
      const list = looseByHost.get(hIndex) ?? [];
      list.push(item);
      looseByHost.set(hIndex, list);
    }
  }

  const mergePerHost = (perHost: Map<number, UnifiedItem<H>[]> | undefined): UnifiedItem<H>[] => {
    if (!perHost || perHost.size === 0) return [];
    const orderedLists = [...perHost.entries()].sort((a, b) => a[0] - b[0]).map(([, list]) => list);
    return mergeHostLists(orderedLists);
  };

  const teams: UnifiedTeam<H>[] = foldedGroups.map((group) => {
    const primary = pickPrimary(group);
    const chief = primary.host.snapshot?.inbox.agents.find((agent) => agent.chief && agent.project === primary.project.id);
    return {
      id: group.key,
      host: primary.host,
      project: primary.project,
      chief,
      items: mergePerHost(groupedByTeam.get(group.key)),
    };
  });

  const loose = mergePerHost(looseByHost);
  if (loose.length) {
    teams.push({ id: '', items: loose });
  }

  return { teams, snoozed, names, needingAbove };
}
