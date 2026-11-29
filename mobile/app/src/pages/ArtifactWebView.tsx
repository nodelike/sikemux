import { StyleSheet, View } from 'react-native';
import { WebView } from 'react-native-webview';

import { openLink } from '@/ui/prompt';
import { useColors } from '@/ui/theme';

function allowRequest(request: { url: string }): boolean {
  const url = request.url;
  if (!url || url === 'about:blank' || url.startsWith('data:')) return true;
  if (/^https?:\/\//i.test(url)) openLink(url);
  return false;
}

export function ArtifactWebView({ html, ready, onReady }: { html: string; ready: boolean; onReady: () => void }) {
  const colors = useColors();
  return (
    <View style={[styles.wrap, { backgroundColor: colors.ground }]}>
      <WebView
        source={{ html, baseUrl: 'about:blank' }}
        originWhitelist={['about:blank', 'data:*']}
        onShouldStartLoadWithRequest={allowRequest}
        onLoadEnd={onReady}
        onError={onReady}
        javaScriptEnabled
        domStorageEnabled={false}
        allowFileAccess={false}
        allowUniversalAccessFromFileURLs={false}
        allowFileAccessFromFileURLs={false}
        mixedContentMode="never"
        setSupportMultipleWindows={false}
        overScrollMode="never"
        showsHorizontalScrollIndicator={false}
        androidLayerType="hardware"
        containerStyle={[styles.container, { backgroundColor: colors.ground }]}
        style={[styles.web, { backgroundColor: colors.ground }, !ready && styles.hidden]}
      />
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { flex: 1 },
  container: { flex: 1 },
  web: { flex: 1 },
  hidden: { opacity: 0 },
});
