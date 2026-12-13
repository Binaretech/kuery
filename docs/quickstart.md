# Your first SQL query

Use Kuery to find out which region earned the most revenue from completed orders. All you need is a small CSV file. The query runs locally.

## Open the sample file

[Download orders.csv](../site/public/examples/orders.csv)

1. [Install Kuery](../README.md#install-a-release) and open a project folder from the welcome window. An empty folder works.
2. Choose **File → Open Data File…** and select `orders.csv`.
3. Check that **Data** shows six rows. Choose **Query files** to open the SQL editor.

## Run the query

Paste this SQL into the editor. Press **⌘ Enter** on macOS or **Ctrl Enter** on Windows and Linux.

```sql
SELECT region,
       COUNT(*) AS orders,
       SUM(revenue) AS revenue
FROM orders
WHERE status = 'completed'
GROUP BY region
ORDER BY revenue DESC;
```

## Check the results

Europe earned the most revenue. The filter excluded its refunded order, so only five of the six orders contribute to the totals.

| Region | Orders | Revenue |
| --- | ---: | ---: |
| Europe | 2 | 215 |
| North America | 1 | 180 |
| Asia Pacific | 2 | 125 |

Try removing the `WHERE` line and running the query again. Europe now shows three orders totaling 275. The original CSV stays unchanged.

If the editor cannot find `orders`, check the table name above the editor. Kuery adds a suffix when two open files share the same name. Use the name shown there.

## Where to go next

- [Query multiple files](guide.md#sql-over-open-files) to combine CSV, JSON and Parquet data.
- [Connect to a database](../README.md#connect-to-a-database) to browse tables and run SQL.
- [Set up agent chat](guide.md#agent-chat-acp) to ask an external agent about your SQL.
