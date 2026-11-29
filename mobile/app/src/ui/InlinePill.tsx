import type { ReactNode } from 'react';
import { Platform, Pressable, StyleSheet, Text, View, type AccessibilityRole } from 'react-native';

import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';

/** A unified rounded pill rendered inline inside `<Text>`, matching the Mac's `chip_face`. */
export function InlinePill({
  mark,
  label,
  title,
  size = 13,
  onPress,
  accessibilityRole,
  accessibilityLabel,
}: {
  mark: ReactNode;
  label: string;
  title?: string;
  size?: number;
  onPress?: () => void;
  accessibilityRole?: AccessibilityRole;
  accessibilityLabel?: string;
}) {
  const styles = useStyles(makeStyles);
  const colors = useColors();
  const height = size + 8;
  const content = (
    <>
      <View style={styles.mark}>{mark}</View>
      <Text style={[styles.label, { fontSize: size }, !title && styles.shrink]} numberOfLines={1}>
        {label}
      </Text>
      {title ? (
        <Text style={[styles.title, { fontSize: size }]} numberOfLines={1}>
          {title}
        </Text>
      ) : null}
    </>
  );

  if (onPress) {
    return (
      <Pressable
        onPress={onPress}
        style={({ pressed }) => [styles.pill, { height }, pressed && { backgroundColor: colors.borderStrong }]}
        accessibilityRole={accessibilityRole ?? 'button'}
        accessibilityLabel={accessibilityLabel ?? (title ? `${label} ${title}` : label)}>
        {content}
      </Pressable>
    );
  }

  return (
    <View
      style={[styles.pill, { height }]}
      accessible
      accessibilityRole={accessibilityRole ?? 'text'}
      accessibilityLabel={accessibilityLabel ?? (title ? `${label} ${title}` : label)}>
      {content}
    </View>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    pill: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 5,
      paddingLeft: 4,
      paddingRight: 6,
      borderRadius: 5,
      backgroundColor: colors.active,
      maxWidth: 260,
      overflow: 'hidden',
      // Android aligns inline View bottoms to text baseline; shift down so pill text aligns with surrounding prose.
      transform: [{ translateY: Platform.OS === 'android' ? 4 : 3 }],
    },
    mark: { width: 15, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
    label: {
      fontFamily: fonts.uiMedium,
      color: colors.ink,
      flexShrink: 0,
      ...Platform.select({ android: { includeFontPadding: false } }),
    },
    shrink: { flexShrink: 1 },
    title: {
      fontFamily: fonts.ui,
      color: colors.secondary,
      flexShrink: 1,
      ...Platform.select({ android: { includeFontPadding: false } }),
    },
  });
