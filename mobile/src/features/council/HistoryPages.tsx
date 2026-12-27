import { Text, View } from "react-native";
import type { Controller } from "./useCouncil";
import { Action, useStyles, useWords } from "./ui";

export function HistoryPages({ c }: { c: Controller }) {
  const s = useStyles(); const w = useWords();
  const page = c.data.historyPage ?? c.page;
  if (!page && !c.data.moreHistory) return null;
  const locked = c.locked || page !== c.page;
  return <View testID="council-history-pages" style={s.inset}>
    <Text style={s.hint}>{w("仅显示部分历史，筛选和搜索限于已载入的记录。", "Partial history. Filters and search only cover loaded records.")}</Text>
    <View style={[s.wrap, { justifyContent: "space-between" }]}>
      <Action label={w("上一页", "Previous page")} disabled={locked || page === 0} onPress={() => { if (!locked && page > 0) c.setPage(page - 1); }} />
      <Text style={s.accent} accessibilityLiveRegion="polite">{w(`第 ${page + 1} 页`, `Page ${page + 1}`)}</Text>
      <Action label={w("下一页", "Next page")} disabled={locked || !c.data.moreHistory} onPress={() => { if (!locked && c.data.moreHistory) c.setPage(page + 1); }} />
    </View>
  </View>;
}
