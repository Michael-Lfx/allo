import {useId,type ReactElement} from "react";
import {useTranslation} from "react-i18next";
import {Area,BarChart,Bar,CartesianGrid,Cell,ComposedChart,Line,ResponsiveContainer,Tooltip,XAxis,YAxis} from "recharts";
import type {series} from "./metrics";

const axisNumberFormat = new Intl.NumberFormat("en", {
  maximumSignificantDigits: 3,
  notation: "compact",
});

const AUXILIARY_CHART_TEXT = {
  fill: "var(--subtle-foreground)",
  fontFamily: "var(--font-mono)",
  fontSize: "var(--text-aux)",
  fontWeight: "var(--text-aux--font-weight)",
  letterSpacing: "var(--text-aux--letter-spacing)",
  lineHeight: "var(--text-aux--line-height)",
};

const TOTAL_LINE_COLOR = "#4f46e5";

const AUXILIARY_TICK_TEXT = {
  fill: "var(--muted-foreground)",
  fontSize: "var(--text-aux)",
  fontWeight: "var(--text-aux--font-weight)",
  letterSpacing: "var(--text-aux--letter-spacing)",
  lineHeight: "var(--text-aux--line-height)",
};

export function UsageBars({points,metric}:{
  points:(ReturnType<typeof series>[number] & {state?:string})[];
  metric:"spent"|"tokens";
}) {
  const patternId=useId();
  const {t}=useTranslation("usage");
  return (
    <ResponsiveContainer width="100%" height="100%" minWidth={0} initialDimension={{width:560,height:150}}>
      <BarChart data={points} margin={{top:6,right:40,bottom:0,left:0}} barCategoryGap={4} barGap={0} accessibilityLayer>
        <defs>
          <pattern id={patternId} width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
            <rect width="6" height="6" fill="var(--primary)"/>
            <rect width="2" height="6" fill="color-mix(in oklch, var(--background) 65%, transparent)"/>
          </pattern>
        </defs>
        <XAxis dataKey="key" axisLine={false} tickLine={false} tickMargin={8} tick={AUXILIARY_CHART_TEXT}
          tickFormatter={key=>points.find(p=>p.key===key)?.today?t("today"):key} minTickGap={22}/>
        <YAxis axisLine={false} tickLine={false} tickMargin={8} width={52} allowDecimals={false}
          domain={[0,"auto"]} tick={AUXILIARY_CHART_TEXT} tickFormatter={value=>axisNumberFormat.format(value)}/>
        <Tooltip filterNull={false} isAnimationActive={false} cursor={{fill:"var(--surface-hover)",radius:4}}
          wrapperStyle={{outline:"none",zIndex:10}} content={({active,payload})=>{
            const point=payload?.[0]?.payload;
            if(!active || !point)return null;
            return <div className="pointer-events-none rounded-8 border border-border bg-popover px-2 py-1 text-aux whitespace-nowrap text-popover-foreground shadow-4" role="status">
              <div className="mb-1 text-aux text-muted-foreground">{point.key}</div>
              <span className="font-mono text-popover-foreground">{point.exact??t("unknown")}</span>{point.state==="partial" && " · "+t("partial")}
            </div>;
          }}/>
        <Bar dataKey="y" name={t(metric)} fill="var(--primary)" radius={[3,3,2,2]} isAnimationActive={false}>
          {points.map(point=><Cell key={point.key} fill={point.today?"url(#"+patternId+")":"var(--primary)"}/>)}
        </Bar>
      </BarChart>
    </ResponsiveContainer>
  );
}

export function ActivityTrend<T extends {key:string}>({
  data,renderedSeries,hoveredKey,setHoveredKey,onSeriesSelect,
  labelFor,fractional,formatX,formatY,tooltip,
}:{
  data:{bucket:string;total:number;[key:string]:string|number}[];
  renderedSeries:{entry:T;dataKey:string;color:string}[];
  hoveredKey:string|null;
  setHoveredKey:(key:string|null)=>void;
  onSeriesSelect:(entry:T)=>void;
  labelFor:(entry:T)=>string;
  fractional:boolean;
  formatX:(value:string)=>string;
  formatY:(value:number)=>string;
  tooltip:(active:boolean,label:string)=>ReactElement;
}) {
  return (
    <ResponsiveContainer
      width="100%"
      height="100%"
      minWidth={0}
      initialDimension={{ width: 1_000, height: 220 }}
    >
      <ComposedChart
        data={data}
        margin={{ top: 8, right: 8, bottom: 0, left: 0 }}
        accessibilityLayer
        onMouseLeave={() => setHoveredKey(null)}
      >
        <CartesianGrid vertical={false} stroke="var(--border)" strokeDasharray="3 5" />
        <XAxis
          dataKey="bucket"
          axisLine={false}
          tickLine={false}
          tickMargin={10}
          minTickGap={48}
          interval="preserveStartEnd"
          tick={AUXILIARY_TICK_TEXT}
          tickFormatter={formatX}
        />
        <YAxis
          axisLine={false}
          tickLine={false}
          tickMargin={10}
          tickCount={3}
          // Sized from the formatted ticks: they range from "0" to "$1,045.44".
          width="auto"
          allowDecimals={fractional}
          domain={[0, (maximum: number) => (maximum > 0 ? maximum * 1.08 : 1)]}
          tick={AUXILIARY_TICK_TEXT}
          tickFormatter={formatY}
        />
        <Tooltip
          isAnimationActive={false}
          allowEscapeViewBox={{ x: false, y: true }}
          cursor={{
            stroke: "var(--border-strong)",
            strokeDasharray: "3 4",
            strokeWidth: 1,
          }}
          wrapperStyle={{ outline: "none", zIndex: 10 }}
          content={({active,label})=>tooltip(!!active,String(label??""))}
        />
        {renderedSeries.map(({ entry, dataKey, color }) => (
          <Area
            key={entry.key}
            dataKey={dataKey}
            name={labelFor(entry)}
            type="monotone"
            stackId="usage"
            fill={color}
            fillOpacity={hoveredKey && hoveredKey !== entry.key ? 0.2 : 0.8}
            stroke="none"
            dot={false}
            activeDot={false}
            isAnimationActive={false}
            className="cursor-pointer transition-opacity duration-150"
            onMouseEnter={() => setHoveredKey(entry.key)}
            onMouseLeave={() => setHoveredKey(null)}
            onClick={() => onSeriesSelect(entry)}
          />
        ))}
        <Line
          dataKey="total"
          type="monotone"
          stroke={TOTAL_LINE_COLOR}
          strokeWidth={2}
          strokeLinecap="round"
          strokeLinejoin="round"
          dot={false}
          activeDot={false}
          isAnimationActive={false}
          tooltipType="none"
          legendType="none"
          pointerEvents="none"
        />
      </ComposedChart>
    </ResponsiveContainer>
  );
}
