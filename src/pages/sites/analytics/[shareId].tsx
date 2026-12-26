import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";
import SiteDetailHeader, { SiteDetailNav } from "@/components/agent-workspace/SiteDetailHeader";
import { useState } from "react";
import { Box, Button, Flex, Heading, Link, Text } from "@chakra-ui/react";

interface Props {
  name: string;
  shareId: string;
  previewPath: string;
  editUrl: string;
  days: number;
  requests: number;
  visitors: number;
  views: number;
  daily: {day:string; visitors:number; views:number}[];
}

export const getServerSideProps: GetServerSideProps<Props> = context => renderPage("analytics", context);

function TrafficTrend({daily}: Pick<Props,"daily">) {
  const [showVisitors, setShowVisitors] = useState(true);
  const [showViews, setShowViews] = useState(true);
  const peak = Math.max(1,...daily.map(row=>Math.max(showViews ? row.views : 0, showVisitors ? row.visitors : 0)));
  const tickStep = Math.ceil(peak / 4);
  const maximum = tickStep * 4;
  const dateTickCount = Math.min(daily.length, 11);
  const dateTicks = Array.from({length:dateTickCount}, (_, i) => Math.round(i * (daily.length - 1) / (dateTickCount - 1)));
  const dateLabel = new Intl.DateTimeFormat("zh-CN", {month:"long", day:"numeric", timeZone:"UTC"});
  const x = (index:number) => 48 + index * 648 / (daily.length - 1);
  const y = (value:number) => 158 - value * 132 / maximum;
  const points = (metric:"visitors"|"views") => daily.map((row,index)=>x(index)+","+y(row[metric])).join(" ");
  return <Box as="figure" mb={6}>
    <svg viewBox="0 0 720 192" width="100%" role="img" aria-label="每日独立访客数和页面浏览量，详细数值见下表">
      {[0,tickStep,2*tickStep,3*tickStep,maximum].map(tick=><g key={tick}>
        <line x1="48" x2="696" y1={y(tick)} y2={y(tick)} stroke="#ddd"/>
        <text x="40" y={y(tick)+4} textAnchor="end" fontSize="12" fill="#555">{tick}</text>
      </g>)}
      {showViews && <polyline points={points("views")} fill="none" stroke="#2563eb" strokeWidth="3"/>}
      {showVisitors && <polyline points={points("visitors")} fill="none" stroke="#08775b" strokeWidth="2" strokeDasharray="5 4"/>}
      {dateTicks.map(index=><text key={index} x={x(index)} y="182" textAnchor="middle" fontSize="12" fill="#555">{dateLabel.format(new Date(daily[index].day))}</text>)}
    </svg>
    <Flex as="figcaption" gap={4} justify="center" fontSize="sm">
      <Button variant="ghost" size="sm" aria-pressed={showVisitors} onClick={()=>setShowVisitors(value=>!value)}
        color={showVisitors ? "#08775b" : "gray.500"}><Box aria-hidden w={4} borderTop="2px dashed currentColor" mr={2}/>独立访客数</Button>
      <Button variant="ghost" size="sm" aria-pressed={showViews} onClick={()=>setShowViews(value=>!value)}
        color={showViews ? "#2563eb" : "gray.500"}><Box aria-hidden w={4} borderTop="3px solid currentColor" mr={2}/>页面浏览量</Button>
    </Flex>
  </Box>;
}

export default function SiteAnalytics({name,shareId,previewPath,editUrl,days,daily,visitors,views,requests}:Props) {
  const detailPath = (tab?:string) => {
    const params = new URLSearchParams({view:"library",librarySection:"站点",librarySiteSettings:shareId});
    if (tab) params.set("siteDetail",tab);
    return "/?" + params;
  };
  return <Box as="main" maxW="960px" mx="auto" p={6}>
    <SiteDetailHeader name={name} previewPath={previewPath} editUrl={editUrl}/>
    <SiteDetailNav>
      <Link href={detailPath()}>设置</Link>
      <Text aria-current="page" fontWeight="semibold">分析</Text>
      <Link href={detailPath("database")}>数据库</Link>
      <Link href={detailPath("plugins")}>插件</Link>
      <Link href={detailPath("scheduled")}>已安排</Link>
    </SiteDetailNav>
    <Flex align="center" wrap="wrap" gap={4} my={6}>
      <Flex flex="1" wrap="wrap" columnGap={{base:4,md:12}} rowGap={3}>
        <Box>独立访客数<Text fontSize="2xl">{visitors}</Text></Box>
        <Box title="预览页面及预览数据接口的成功请求">请求数<Text fontSize="2xl">{requests}</Text></Box>
        <Box>页面浏览量<Text fontSize="2xl">{views}</Text></Box>
      </Flex>
      <Flex as="nav" aria-label="日期范围" p="2px" bg="gray.100" borderRadius="10px">
        {[7,30].map(n=><Link key={n} href={"?days="+n} aria-current={n===days?"page":undefined}
          minW={n===7?"40px":"48px"} h="24px" lineHeight="24px" textAlign="center" fontSize="12px"
          bg={n===days?"#fcfcfc":"transparent"} borderRadius="8px">{n} 天</Link>)}
      </Flex>
    </Flex>
    <Flex align="center" justify="space-between" mb={3}>
      <Heading as="h2" size="md">流量趋势</Heading><Text fontSize="sm" color="gray.600">每日</Text>
    </Flex>
    <TrafficTrend daily={daily}/>
    <Heading as="h2" size="md" my={3}>热门路径</Heading>
    {views > 0 ? <Box as="table" width="full" mb={6} fontSize="sm" sx={{"& th, & td":{textAlign:"start",py:2,borderBottom:"1px solid #eee"}}}>
      <thead><tr><th>路径</th><th>独立访客数</th><th title="此路径的页面访问请求">请求数</th></tr></thead>
      <tbody><tr><td><Link href={previewPath} aria-label="访问站点首页">/</Link></td><td>{visitors}</td><td>{views}</td></tr></tbody>
    </Box> : <Text mb={6}>暂无页面访问记录</Text>}
    <Heading as="h2" size="md" mb={3}>每日明细</Heading>
    <Box as="table" w="full" fontSize="sm" sx={{"& th, & td":{textAlign:"start",py:2,borderBottom:"1px solid #eee"}}}>
      <thead><tr><th>日期（UTC）</th><th>独立访客数</th><th>页面浏览量</th></tr></thead>
      <tbody>{daily.map(row=><tr key={row.day}><td>{row.day}</td><td>{row.visitors}</td><td>{row.views}</td></tr>)}</tbody>
    </Box>
  </Box>;
}
