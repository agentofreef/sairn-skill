import { memo } from 'react';
import Markdown from 'react-markdown';
import rehypeKatex from 'rehype-katex';
import remarkMath from 'remark-math';

export const MessageBody = memo(function MessageBody({ text }: { text: string }) {
  return <section className="markdown">
    <Markdown skipHtml remarkPlugins={[remarkMath]} rehypePlugins={[[rehypeKatex, { trust: false, maxExpand: 500, maxSize: 20 }]]}
      urlTransform={() => ''} components={{ a: ({ children }) => <>{children}</>, img: ({ alt }) => <>{alt}</> }}>
      {text}
    </Markdown>
  </section>;
});
