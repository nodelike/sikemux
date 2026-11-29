import { memo, type ReactNode } from 'react';
import { Pressable, StyleSheet, Text, View, type StyleProp, type ViewStyle } from 'react-native';

import { Icon } from './Icon';
import { fonts, type Palette, translucent, typeFor, useColors, useStyles } from './theme';

/** A list's small-caps label, with a hairline running to the right as on the Mac's rail. */
export const SectionLabel = memo(function SectionLabel({
  children,
  count,
  action,
}: {
  children: string;
  count?: number;
  action?: ReactNode;
}) {
  const styles = useStyles(makeStyles);
  return (
    <View style={styles.sectionLabel}>
      <Text style={styles.sectionLabelText}>{children}</Text>
      {count !== undefined ? <Text style={styles.sectionCount}>{count}</Text> : null}
      <View style={styles.sectionRule} />
      {action}
    </View>
  );
});

export const Rows = memo(function Rows({ children, style }: { children: ReactNode; style?: StyleProp<ViewStyle> }) {
  const styles = useStyles(makeStyles);
  return <View style={[styles.rows, style]}>{children}</View>;
});

export const Row = memo(function Row({
  mark,
  name,
  lead,
  host,
  title,
  folder,
  aside,
  detail,
  place,
  end,
  onPress,
  onLongPress,
  dim,
  detailLines = 1,
  under,
  after,
}: {
  mark?: ReactNode;
  /** The agent's name, small and dim with the row's counts and state at its end, as the Mac's rail sets it. */
  name?: string | null;
  /** The agent it works under, named before its own name when the row does not hang under that agent's row. */
  lead?: string;
  /** The linked host the agent runs on, marked before its name as the Mac's rail marks it and said to TalkBack. */
  host?: string;
  title?: string;
  /** Marks the title itself as a project with the coloured folder. */
  folder?: boolean;
  /** Quiet words after the title on its line, such as a chief's role; they shrink first, so the title stays whole. */
  aside?: string;
  detail?: ReactNode;
  /** The project the row belongs to, marked with the folder the Mac's rail puts beside it. */
  place?: string | null;
  end?: ReactNode;
  onPress?: () => void;
  onLongPress?: () => void;
  dim?: boolean;
  detailLines?: number;
  /** One more line below the detail. */
  under?: ReactNode;
  /** A control of its own at the row's end, beside the row's press rather than inside it, as nested presses misbehave on iOS. */
  after?: ReactNode;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const handle = name ? `@${name}` : undefined;
  const label = title ?? handle;
  const named = title ? handle : undefined;
  const row = (
    <Pressable
      onPress={onPress}
      onLongPress={onLongPress}
      accessibilityRole={onPress ? 'button' : undefined}
      style={({ pressed }) => [
        styles.row,
        !place && !detail && !under && styles.rowOneLine,
        after ? styles.rowBeside : null,
        pressed && onPress && styles.rowPressed,
      ]}>
      {mark ? <View style={styles.mark}>{mark}</View> : null}
      <View style={styles.rowBody}>
        <View style={styles.rowLabel}>
          {folder ? <Icon name="IconFolder" size={13} color={colors.live} /> : null}
          <Text
            style={[styles.rowTitle, aside ? styles.rowTitleWhole : null, { color: dim ? colors.tertiary : colors.ink }]}
            numberOfLines={1}>
            {label}
          </Text>
          {aside ? (
            <Text style={styles.rowAside} numberOfLines={1}>
              {aside}
            </Text>
          ) : null}
        </View>
        {place ? (
          <View style={styles.rowPlace}>
            <Icon name="IconFolder" size={11} color={colors.live} />
            <Text style={[styles.rowDetail, styles.rowPlaceText]} numberOfLines={1}>
              {place}
              {detail ? <> · {detail}</> : null}
            </Text>
          </View>
        ) : detail ? (
          <Text style={styles.rowDetail} numberOfLines={detailLines}>
            {detail}
          </Text>
        ) : null}
        {under ? (
          <Text style={styles.rowDetail} numberOfLines={1}>
            {under}
          </Text>
        ) : null}
      </View>
      {named || lead || host || end ? (
        <View style={styles.rowEnd}>
          {host ? (
            <View style={dim && styles.rowHostDim} accessible accessibilityLabel={host}>
              <Icon name="IconLaptop" size={11} color={colors.host} />
            </View>
          ) : null}
          {lead ? (
            <Text style={styles.rowName} numberOfLines={1}>
              {`@${lead} ›`}
            </Text>
          ) : null}
          {named ? (
            <Text style={styles.rowName} numberOfLines={1}>
              {named}
            </Text>
          ) : null}
          {end}
        </View>
      ) : null}
    </Pressable>
  );
  if (!after) return row;
  return (
    <View style={styles.rowWith}>
      {row}
      {after}
    </View>
  );
});

const ROW_INSET = 8;
const MARK = 20;
const ROW_GAP = 2;

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    sectionLabel: { flexDirection: 'row', alignItems: 'center', gap: 10, paddingTop: 18, paddingBottom: 6, paddingHorizontal: 8 },
    sectionLabelText: { fontFamily: fonts.uiMedium, fontSize: 11, letterSpacing: 1.76, textTransform: 'uppercase', color: colors.tertiary },
    sectionCount: { marginLeft: -4, fontFamily: fonts.uiMedium, fontSize: 11, color: colors.inkDim, fontVariant: ['tabular-nums'] },
    sectionRule: { flex: 1, height: 1, backgroundColor: translucent(colors.ink, 0.09) },
    rows: { gap: ROW_GAP },
    row: {
      minHeight: 48,
      flexDirection: 'row',
      alignItems: 'center',
      gap: 10,
      paddingHorizontal: ROW_INSET,
      paddingVertical: 6,
      borderRadius: 9,
    },
    rowOneLine: { minHeight: 36 },
    rowPressed: { backgroundColor: colors.active },
    rowWith: { flexDirection: 'row', alignItems: 'center', paddingRight: ROW_INSET },
    rowBeside: { flex: 1, minWidth: 0 },
    mark: { width: MARK, height: MARK, alignItems: 'center', justifyContent: 'center' },
    rowBody: { flex: 1, minWidth: 0 },
    rowLabel: { flexDirection: 'row', alignItems: 'center', gap: 5 },
    rowTitle: { ...type.row, fontSize: 14.5, flexShrink: 1 },
    rowTitleWhole: { flexShrink: 0 },
    rowHostDim: { opacity: 0.55 },
    rowAside: { flexShrink: 1, marginLeft: 6, fontFamily: fonts.ui, fontSize: 14.5, color: colors.tertiary },
    rowName: { maxWidth: 110, fontFamily: fonts.ui, fontSize: 11.5, color: colors.tertiary },
    rowDetail: { ...type.meta, fontSize: 12, marginTop: 1 },
    rowPlace: { flexDirection: 'row', alignItems: 'center', gap: 4, marginTop: 1 },
    rowPlaceText: { flexShrink: 1, marginTop: 0 },
    rowEnd: { minWidth: 20, alignItems: 'center', justifyContent: 'center', flexDirection: 'row', gap: 6 },
  });
};
