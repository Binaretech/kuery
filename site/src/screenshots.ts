export const screenshots = {
  'file-sql.jpg':
    'File SQL joining orders.csv with targets.json to compare monthly revenue against regional targets.',
  'database-browser.jpg': 'SQLite orders table in the project explorer beside a PostgreSQL connection.',
  'file-data.jpg': 'Kuery showing all 8,400 rows of orders.csv with typed column headers.',
  'profile-overview.jpg':
    'Profile view showing the discount column with 57% nulls and distributions for all 12 columns.',
  'plan-graph.png': 'PostgreSQL EXPLAIN graph with the sequential scan of orders selected.',
  'write-review.png': 'Write review flagging an UPDATE without a WHERE clause as risky.',
  'redis-console.png': 'Redis console showing product name, price, category and stock returned by HGETALL.',
  'agent-chat.png':
    'Agent Chat with the OpenCode ACP command and the choice to connect with Kuery tools or chat only.',
} as const;
