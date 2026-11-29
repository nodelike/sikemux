import { createContext, memo, type ReactNode, useContext, useEffect, useMemo, useState } from 'react';
import { Animated, Easing, Platform } from 'react-native';
import { SvgXml } from 'react-native-svg';

import { buddyStateOfTurn, type BuddyState } from '@shared/buddies/catalogue';
import { drawnFace, type DrawnFace } from '@shared/buddies/faces';
import { buddyMarkup, FULL_BOX } from '@shared/buddies/render';
import type { AgentFace as Face, FaceStyle, TurnState } from '@shared/wire.generated';
import { AgentIcon } from '@/ui/Icon';
import { useAnimating } from '@/ui/motion';

/** The faces the host's agents wear, by agent id, and the style they are drawn in. */
export interface Faces {
  readonly faces: Readonly<Record<string, Face | null>>;
  readonly style: FaceStyle;
}

export const FacesContext = createContext<Faces | undefined>(undefined);

const useFaces = () => useContext(FacesContext);

type Motion = { axis: 'translateX' | 'translateY'; ms: number; at: number[]; by: number[]; bounce?: boolean };

/* The host app's bob, hop and shake, moving the whole buddy by these many units of its drawing. */
const MOTION: Partial<Record<BuddyState, Motion>> = {
  working: { axis: 'translateY', ms: 700, at: [0, 1], by: [0, -0.8], bounce: true },
  waiting: { axis: 'translateY', ms: 1200, at: [0, 0.25, 0.55, 1], by: [0, -1.8, 0, 0] },
  error: { axis: 'translateX', ms: 500, at: [0, 0.25, 0.5, 0.75, 1], by: [0, 0.5, -0.5, 0.3, 0] },
};

// One shared native driver clock per motion state keeps dozens of active buddy rows on 1-3 loops total.
type SharedClock = { value: Animated.Value; loop: Animated.CompositeAnimation | null; refs: number };
const clocks = new Map<BuddyState, SharedClock>();

function getClock(state: BuddyState): SharedClock {
  let clock = clocks.get(state);
  if (!clock) {
    clock = { value: new Animated.Value(0), loop: null, refs: 0 };
    clocks.set(state, clock);
  }
  return clock;
}

function retainClock(state: BuddyState, motion: Motion): Animated.Value {
  const clock = getClock(state);
  clock.refs += 1;
  if (clock.refs === 1) {
    clock.value.setValue(0);
    const step = (toValue: number) =>
      Animated.timing(clock.value, {
        toValue,
        duration: motion.ms,
        easing: motion.bounce ? Easing.inOut(Easing.ease) : Easing.linear,
        useNativeDriver: true,
      });
    clock.loop = Animated.loop(motion.bounce ? Animated.sequence([step(1), step(0)]) : step(1));
    clock.loop.start();
  }
  return clock.value;
}

function releaseClock(state: BuddyState) {
  const clock = clocks.get(state);
  if (!clock) return;
  clock.refs = Math.max(0, clock.refs - 1);
  if (clock.refs === 0) {
    clock.loop?.stop();
    clock.loop = null;
  }
}

let nextUid = 0;
const XML_CACHE_LIMIT = 256;
const xmlCache = new Map<string, string>();

function cachedBuddyXml(look: DrawnFace, state: BuddyState, uid: string, box: string): string {
  if (Platform.OS === 'web') return buddyMarkup(look.pack, look.shape, look.color, state, uid, box);
  const key = `${look.pack.id}|${look.shape.id}|${look.color}|${state}|${box}`;
  const hit = xmlCache.get(key);
  if (hit) return hit;
  const xml = buddyMarkup(look.pack, look.shape, look.color, state, 'bd', box);
  if (xmlCache.size >= XML_CACHE_LIMIT) xmlCache.delete(xmlCache.keys().next().value!);
  xmlCache.set(key, xml);
  return xml;
}

function Moving({ state, motion, scale, children }: { state: BuddyState; motion: Motion; scale: number; children: ReactNode }) {
  const phase = getClock(state).value;
  useEffect(() => {
    retainClock(state, motion);
    return () => releaseClock(state);
  }, [state, motion]);
  const offset = useMemo(
    () => phase.interpolate({ inputRange: motion.at, outputRange: motion.by.map((units) => units * scale) }),
    [phase, motion, scale],
  );
  const transform = motion.axis === 'translateX' ? [{ translateX: offset }] : [{ translateY: offset }];
  return <Animated.View style={{ transform }}>{children}</Animated.View>;
}

/** An agent's character as the host's app draws it, moving as it does there while motion is allowed. */
export const Buddy = memo(function Buddy({
  look,
  moves,
  state,
  size,
}: {
  look: DrawnFace;
  moves: boolean;
  state: BuddyState;
  size: number;
}) {
  const [uid] = useState(() => (Platform.OS === 'web' ? `bd${++nextUid}` : 'bd'));
  const box = look.box ?? FULL_BOX;
  const xml = useMemo(() => cachedBuddyXml(look, state, uid, box), [look, state, uid, box]);
  const animating = useAnimating();
  const motion = moves && animating ? MOTION[state] : undefined;
  const art = <SvgXml xml={xml} width={size} height={size} />;
  if (!motion) return art;
  const side = Number(box.split(' ')[2]) || 24;
  return (
    <Moving state={state} motion={motion} scale={size / side}>
      {art}
    </Moving>
  );
});

/**
 * The face the host gave the agent, otherwise its agent's logo. One the host has not listed, such as a chat about to
 * start, wears the face the host's style gives it while faces are on.
 */
export const AgentFace = memo(function AgentFace({
  agentId,
  provider,
  turn,
  asking,
  size,
  logoSize = size,
  still,
  gone,
}: {
  agentId?: string | null;
  provider: string;
  /** How its turn stands, which the face wears. */
  turn?: TurnState;
  /** It waits on the person to answer its call, whatever its turn says. */
  asking?: boolean;
  size: number;
  logoSize?: number;
  /** It keeps still, as a mark inside a line of words does. */
  still?: boolean;
  /** What an agent the host no longer lists wore, or null for its logo. */
  gone?: Face | null;
}) {
  const faces = useFaces();
  const listed = agentId ? faces?.faces[agentId] : undefined;
  const face = listed === undefined ? gone : listed;
  const wears = face === undefined ? !!faces?.style.on : face !== null;
  const look = useMemo(
    () => (faces && agentId && wears ? drawnFace({ id: agentId }, face, faces.style) : null),
    [faces, agentId, wears, face],
  );
  return look && faces ? (
    <Buddy
      look={look}
      moves={faces.style.motion && !still}
      state={asking ? 'waiting' : turn ? buddyStateOfTurn(turn) : 'idle'}
      size={size}
    />
  ) : (
    <AgentIcon provider={provider} size={logoSize} />
  );
});
