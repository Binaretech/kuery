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
    'Agent Chat with the OpenCode command and the choice to connect with Kuery tools or chat only.',
  'visualize-chart.png':
    'Visualize Chart page with revenue summed by region and coloured by status in orders.csv.',
  'visualize-dashboard.png':
    'A Visualize dashboard of orders.csv with key figures, revenue by region, orders by status and a pivot table.',
  'visualize-filter.png':
    'The same dashboard filtered to Europe: three orders worth 275, split into completed and refunded.',
  'dashboard-queries.png':
    'A dashboard with three queries: monthly orders, sales by customer segment and country, and customers by segment.',
  'dashboard-combine.png':
    'Combine queries joining orders and customers by customer_id, with the LEFT JOIN that Kuery wrote.',
} as const;
