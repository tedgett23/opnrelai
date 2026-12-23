-- The rule leads to a team for each group it matches, made when first needed.
alter table sso_rules add team_from_group boolean not null default false;
alter table sso_rules add check (not team_from_group or (team_id is null and role_id is null));

-- Which team stands for which group, so a team can be renamed here.
create table sso_teams (
    connection_id uuid not null references sso_connections on delete cascade,
    org_id        uuid not null,
    group_name    text not null,
    team_id       uuid not null,
    primary key (connection_id, org_id, group_name),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade
);
